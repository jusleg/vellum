use super::{Store, StoreError, fmt_ts, parse_opt_ts_col};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;
use vellum_core::{
    MAX_WEBHOOK_BYTES,
    bindings::{self, Sample, validate_source_name},
    types::ScreenKind,
};

pub const MIN_POLL_INTERVAL_SECS: u32 = 60;
pub const MAX_POLL_INTERVAL_SECS: u32 = 86_400;
pub const MAX_POLL_URL_BYTES: usize = 2_048;
pub const MAX_POLL_HEADERS: usize = 16;
pub const MAX_POLL_HEADER_NAME_BYTES: usize = 128;
pub const MAX_POLL_HEADER_VALUE_BYTES: usize = 2_048;
pub const MAX_POLL_ERROR_BYTES: usize = 256;

const FORBIDDEN_POLL_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "te",
    "upgrade",
    "proxy-connection",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollConfig {
    pub url: String,
    pub interval_secs: u32,
    /// `None` preserves existing headers when updating a polled source (or empty on insert);
    /// `Some(map)` replaces them (`BTreeMap::new()` clears all headers).
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollPatch {
    Keep,
    Clear,
    Set(PollConfig),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollJob {
    pub name: String,
    pub url: String,
    pub interval_secs: u32,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceInfo {
    pub name: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub stale_after_secs: Option<u32>,
    pub stale: bool,
    pub screen_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_interval_secs: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub poll_header_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_polled_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_poll_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_poll_at: Option<DateTime<Utc>>,
}

pub fn validate_poll_url_syntax(raw: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_POLL_URL_BYTES {
        return Err(StoreError::InvalidInput(format!(
            "poll_url must be 1..={MAX_POLL_URL_BYTES} bytes"
        )));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| StoreError::InvalidInput(format!("invalid poll_url: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(StoreError::InvalidInput(
            "poll_url scheme must be http or https".into(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(StoreError::InvalidInput(
            "poll_url must not contain embedded credentials; use poll_headers instead".into(),
        ));
    }
    if parsed.host_str().is_none_or(|h| h.is_empty()) {
        return Err(StoreError::InvalidInput(
            "poll_url must include a host".into(),
        ));
    }
    if parsed.fragment().is_some() {
        return Err(StoreError::InvalidInput(
            "poll_url must not contain a fragment".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_poll_headers(headers: &BTreeMap<String, String>) -> Result<(), StoreError> {
    if headers.len() > MAX_POLL_HEADERS {
        return Err(StoreError::InvalidInput(format!(
            "poll_headers supports at most {MAX_POLL_HEADERS} entries"
        )));
    }
    for (k, v) in headers {
        if k.is_empty()
            || k.len() > MAX_POLL_HEADER_NAME_BYTES
            || !k.bytes().all(is_valid_header_token)
        {
            return Err(StoreError::InvalidInput(format!(
                "invalid poll_headers key '{k}'"
            )));
        }
        if FORBIDDEN_POLL_HEADERS.contains(&k.to_ascii_lowercase().as_str()) {
            return Err(StoreError::InvalidInput(format!(
                "poll_headers key '{k}' is forbidden"
            )));
        }
        if v.len() > MAX_POLL_HEADER_VALUE_BYTES
            || v.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(StoreError::InvalidInput(format!(
                "invalid poll_headers value for '{k}'"
            )));
        }
    }
    Ok(())
}

fn is_valid_header_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

fn parse_headers_json(raw: Option<String>) -> BTreeMap<String, String> {
    raw.and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        .unwrap_or_default()
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn info(row: &rusqlite::Row<'_>, now: DateTime<Utc>) -> rusqlite::Result<SourceInfo> {
    let updated_at = parse_opt_ts_col(row, 1)?;
    let stale_after_secs: Option<u32> = row.get(2)?;
    let poll_headers_raw: Option<String> = row.get(6)?;
    let poll_header_names = parse_headers_json(poll_headers_raw).into_keys().collect();
    Ok(SourceInfo {
        name: row.get(0)?,
        updated_at,
        stale_after_secs,
        stale: updated_at
            .zip(stale_after_secs)
            .is_some_and(|(t, ttl)| (now - t).num_seconds() >= i64::from(ttl)),
        screen_count: row.get(3)?,
        poll_url: row.get(4)?,
        poll_interval_secs: row.get(5)?,
        poll_header_names,
        last_polled_at: parse_opt_ts_col(row, 7)?,
        last_poll_error: row.get(8)?,
        next_poll_at: parse_opt_ts_col(row, 9)?,
    })
}

fn read(
    conn: &Connection,
    name: &str,
    now: DateTime<Utc>,
) -> Result<(SourceInfo, Value), StoreError> {
    let (metadata, raw) = conn
        .query_row(
            "SELECT name, updated_at, stale_after_secs,
                (SELECT COUNT(*) FROM screen_sources WHERE name=s.name),
                poll_url, poll_interval_secs, poll_headers_json,
                last_polled_at, last_poll_error, next_poll_at, data_json
         FROM sources s WHERE name=?1",
            [name],
            |r| Ok((info(r, now)?, r.get::<_, Option<String>>(10)?)),
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("source '{name}' not found")))?;
    Ok((
        metadata,
        serde_json::from_str(raw.as_deref().unwrap_or("null"))?,
    ))
}

pub(super) fn sync_dependencies(
    conn: &Connection,
    id: &str,
    kind: ScreenKind,
    definition: &str,
) -> Result<(), StoreError> {
    conn.execute("DELETE FROM screen_sources WHERE screen_id=?1", [id])?;
    if kind == ScreenKind::Dsl {
        for name in bindings::dependencies(&serde_json::from_str(definition)?)? {
            if conn.execute(
                "INSERT INTO screen_sources(screen_id,name)
                 SELECT ?1,name FROM sources WHERE name=?2",
                params![id, name],
            )? == 0
            {
                return Err(StoreError::NotFound(format!(
                    "create source '{name}' before restoring this layout"
                )));
            }
        }
    }
    Ok(())
}

impl Store {
    pub fn list_sources(&self, now: DateTime<Utc>) -> Result<Vec<SourceInfo>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT name, updated_at, stale_after_secs,
                    (SELECT COUNT(*) FROM screen_sources WHERE name=s.name),
                    poll_url, poll_interval_secs, poll_headers_json,
                    last_polled_at, last_poll_error, next_poll_at
             FROM sources s ORDER BY name",
        )?;
        Ok(stmt
            .query_map([], |r| info(r, now))?
            .collect::<Result<_, _>>()?)
    }

    pub fn get_source(
        &self,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<(SourceInfo, Value), StoreError> {
        validate_source_name(name)?;
        let conn = self.lock()?;
        read(&conn, name, now)
    }

    pub fn upsert_source(&self, name: &str, ttl: Option<u32>) -> Result<(), StoreError> {
        self.upsert_source_with_poll(name, ttl, PollPatch::Keep)
    }

    pub fn upsert_source_with_poll(
        &self,
        name: &str,
        ttl: Option<u32>,
        poll: PollPatch,
    ) -> Result<(), StoreError> {
        validate_source_name(name)?;
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput(
                "stale_after_secs must be positive".into(),
            ));
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match poll {
            PollPatch::Keep => {
                tx.execute(
                    "INSERT INTO sources(name,stale_after_secs) VALUES (?1,?2)
                     ON CONFLICT(name) DO UPDATE SET stale_after_secs=excluded.stale_after_secs",
                    params![name, ttl],
                )?;
            }
            PollPatch::Clear => {
                tx.execute(
                    "INSERT INTO sources(name,stale_after_secs) VALUES (?1,?2)
                     ON CONFLICT(name) DO UPDATE SET
                        stale_after_secs=excluded.stale_after_secs,
                        poll_url=NULL,
                        poll_interval_secs=NULL,
                        poll_headers_json=NULL,
                        last_poll_error=NULL,
                        next_poll_at=NULL",
                    params![name, ttl],
                )?;
            }
            PollPatch::Set(cfg) => {
                let url = validate_poll_url_syntax(&cfg.url)?;
                if !(MIN_POLL_INTERVAL_SECS..=MAX_POLL_INTERVAL_SECS).contains(&cfg.interval_secs) {
                    return Err(StoreError::InvalidInput(format!(
                        "poll_interval_secs must be between {MIN_POLL_INTERVAL_SECS} and {MAX_POLL_INTERVAL_SECS}"
                    )));
                }
                let headers_json = match cfg.headers {
                    Some(map) => {
                        validate_poll_headers(&map)?;
                        if map.is_empty() {
                            None
                        } else {
                            Some(serde_json::to_string(&map)?)
                        }
                    }
                    None => tx
                        .query_row(
                            "SELECT poll_headers_json FROM sources WHERE name=?1",
                            [name],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()?
                        .flatten(),
                };
                tx.execute(
                    "INSERT INTO sources(name,stale_after_secs,poll_url,poll_interval_secs,poll_headers_json,next_poll_at)
                     VALUES (?1,?2,?3,?4,?5,NULL)
                     ON CONFLICT(name) DO UPDATE SET
                        stale_after_secs=excluded.stale_after_secs,
                        poll_url=excluded.poll_url,
                        poll_interval_secs=excluded.poll_interval_secs,
                        poll_headers_json=excluded.poll_headers_json,
                        last_poll_error=NULL,
                        next_poll_at=NULL",
                    params![name, ttl, url, cfg.interval_secs, headers_json],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_poll_job(&self, name: &str) -> Result<Option<PollJob>, StoreError> {
        validate_source_name(name)?;
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT name, poll_url, poll_interval_secs, poll_headers_json
                 FROM sources WHERE name=?1 AND poll_url IS NOT NULL AND poll_interval_secs IS NOT NULL",
                [name],
                |r| {
                    Ok(PollJob {
                        name: r.get(0)?,
                        url: r.get(1)?,
                        interval_secs: r.get(2)?,
                        headers: parse_headers_json(r.get(3)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_due_poll_sources(
        &self,
        now: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<PollJob>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT name, poll_url, poll_interval_secs, poll_headers_json
             FROM sources
             WHERE poll_url IS NOT NULL
               AND poll_interval_secs IS NOT NULL
               AND (next_poll_at IS NULL OR next_poll_at <= ?1)
             ORDER BY COALESCE(next_poll_at, '') ASC, name ASC
             LIMIT ?2",
        )?;
        let jobs = stmt
            .query_map(params![fmt_ts(now), limit as i64], |r| {
                Ok(PollJob {
                    name: r.get(0)?,
                    url: r.get(1)?,
                    interval_secs: r.get(2)?,
                    headers: parse_headers_json(r.get(3)?),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(jobs)
    }

    pub fn record_poll_success(
        &self,
        name: &str,
        data: &Value,
        now: DateTime<Utc>,
        next_poll_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        validate_source_name(name)?;
        let raw = serde_json::to_string(data)?;
        if raw.len() > MAX_WEBHOOK_BYTES {
            return Err(StoreError::InvalidInput(
                "polled source payload exceeds 128 KiB".into(),
            ));
        }
        let now_s = fmt_ts(now);
        let next_s = fmt_ts(next_poll_at);
        let updated = self.lock()?.execute(
            "UPDATE sources
             SET data_json=?1, updated_at=?2, last_polled_at=?2, last_poll_error=NULL, next_poll_at=?3
             WHERE name=?4 AND poll_url IS NOT NULL",
            params![raw, now_s, next_s, name],
        )?;
        Ok(updated > 0)
    }

    pub fn record_poll_error(
        &self,
        name: &str,
        error: &str,
        now: DateTime<Utc>,
        next_poll_at: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        validate_source_name(name)?;
        let msg = truncate_utf8(error.trim(), MAX_POLL_ERROR_BYTES);
        let now_s = fmt_ts(now);
        let next_s = fmt_ts(next_poll_at);
        let updated = self.lock()?.execute(
            "UPDATE sources
             SET last_polled_at=?1, last_poll_error=?2, next_poll_at=?3
             WHERE name=?4 AND poll_url IS NOT NULL",
            params![now_s, msg, next_s, name],
        )?;
        Ok(updated > 0)
    }

    /// A webhook's token must still be active at write time, even after a delete/recreate.
    pub fn push_source(
        &self,
        name: &str,
        data: &Value,
        token_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        validate_source_name(name)?;
        let raw = serde_json::to_string(data)?;
        if raw.len() > MAX_WEBHOOK_BYTES {
            return Err(StoreError::InvalidInput(
                "source payload exceeds 128 KiB".into(),
            ));
        }
        let conn = self.lock()?;
        if conn.execute(
            "UPDATE sources SET data_json=?1, updated_at=?2
             WHERE name=?3 AND (?4 IS NULL OR EXISTS(
                 SELECT 1 FROM tokens WHERE id=?4 AND scope='source'
                 AND screen_slug=?3 AND revoked_at IS NULL))",
            params![raw, fmt_ts(now), name, token_id],
        )? == 0
        {
            return Err(StoreError::NotFound(
                "source not found or token no longer active".into(),
            ));
        }
        Ok(())
    }

    pub fn delete_source(&self, name: &str, now: DateTime<Utc>) -> Result<(), StoreError> {
        validate_source_name(name)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(slug) = tx
            .query_row(
                "SELECT slug FROM screens JOIN screen_sources ON screens.id=screen_id
             WHERE name=?1 LIMIT 1",
                [name],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Err(StoreError::Conflict(format!(
                "source in use by screen '{slug}'"
            )));
        }
        if tx.execute("DELETE FROM sources WHERE name=?1", [name])? == 0 {
            return Err(StoreError::NotFound("unknown source".into()));
        }
        tx.execute(
            "UPDATE tokens SET revoked_at=?1
             WHERE scope='source' AND screen_slug=?2 AND revoked_at IS NULL",
            params![fmt_ts(now), name],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Fetch a coherent snapshot of only the sources referenced by this layout.
    pub fn resolve_layout(&self, doc: &mut Value, now: DateTime<Utc>) -> Result<bool, StoreError> {
        let names = bindings::dependencies(doc)?;
        if names.is_empty() {
            return Ok(false);
        }
        let mut samples = BTreeMap::new();
        {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            for name in names {
                let (metadata, data) = read(&tx, &name, now)?;
                samples.insert(
                    name,
                    Sample {
                        data,
                        stale: metadata.stale,
                    },
                );
            }
            tx.commit()?;
        }
        bindings::resolve(doc, &samples)?;
        Ok(true)
    }
}
