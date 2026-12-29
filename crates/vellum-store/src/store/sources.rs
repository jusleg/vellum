use super::{Store, StoreError, fmt_ts, parse_opt_ts_col};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use vellum_core::{
    MAX_WEBHOOK_BYTES,
    bindings::{self, Sample, validate_source_name},
    types::ScreenKind,
};

#[derive(Serialize)]
pub struct SourceInfo {
    pub name: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub stale_after_secs: Option<u32>,
    pub stale: bool,
    pub screen_count: u32,
}

fn info(row: &rusqlite::Row<'_>, now: DateTime<Utc>) -> rusqlite::Result<SourceInfo> {
    let updated_at = parse_opt_ts_col(row, 1)?;
    let stale_after_secs: Option<u32> = row.get(2)?;
    Ok(SourceInfo {
        name: row.get(0)?,
        updated_at,
        stale_after_secs,
        stale: updated_at
            .zip(stale_after_secs)
            .is_some_and(|(t, ttl)| (now - t).num_seconds() >= i64::from(ttl)),
        screen_count: row.get(3)?,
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
                (SELECT COUNT(*) FROM screen_sources WHERE name=s.name), data_json
         FROM sources s WHERE name=?1",
            [name],
            |r| Ok((info(r, now)?, r.get::<_, Option<String>>(4)?)),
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
                    (SELECT COUNT(*) FROM screen_sources WHERE name=s.name)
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
        validate_source_name(name)?;
        if ttl == Some(0) {
            return Err(StoreError::InvalidInput(
                "stale_after_secs must be positive".into(),
            ));
        }
        self.lock()?.execute(
            "INSERT INTO sources(name,stale_after_secs) VALUES (?1,?2)
             ON CONFLICT(name) DO UPDATE SET stale_after_secs=excluded.stale_after_secs",
            params![name, ttl],
        )?;
        Ok(())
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
