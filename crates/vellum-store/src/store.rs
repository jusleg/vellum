mod sources;
pub use sources::{
    MAX_POLL_INTERVAL_SECS, MIN_POLL_INTERVAL_SECS, PollConfig, PollJob, PollPatch, SourceInfo,
    validate_poll_headers, validate_poll_url_syntax,
};
use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use chrono_tz::Tz;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use url::{Host, Url};
use uuid::Uuid;
use vellum_core::scheduler::{
    BatteryPinAction, ScheduleDecision, ScheduleInput, ScheduleSelection, SchedulerState,
    TimeWindow, evaluate_battery_hysteresis, evaluate_schedule,
};
use vellum_core::types::{
    AlertPin, AlertSeverity, BitDepth, Device, DeviceTelemetrySample, DitherMode, PlaylistItem,
    RevisionAuthor, Screen, ScreenKind, ScreenRevision, TokenRecord, TokenScope, normalize_mac,
    validate_dimensions, validate_slug,
};
use vellum_core::{
    DEFAULT_HEIGHT, DEFAULT_QUIET_REFRESH_SECS, DEFAULT_REFRESH_SECS, DEFAULT_WIDTH,
};

use crate::auth::{
    CreatedOAuthToken, CreatedSession, CreatedToken, OAuthAuthCode, OAuthClient, OAuthTokenRecord,
    OidcSession, PendingOAuthConsent, PendingOidcAuth, compute_content_hash, constant_time_eq_hex,
    generate_friendly_id, generate_secret_token, sha256_hex,
};
use crate::error::StoreError;
use crate::migrations::run_migrations;

pub const DEFAULT_DEVICE_LOG_RING_SIZE: usize = 100;
const MAX_OAUTH_CLIENTS: i64 = 64;
const MAX_PENDING_AUTH_ROWS: i64 = 256;
const MAX_PENDING_CONSENT_ROWS: i64 = 256;
const MAX_TELEMETRY_ROWS_PER_DEVICE: i64 = 2_000;
const MAX_REVISIONS_PER_SCREEN: i64 = 50;

/// Thread-safe SQLite store wrapping a synchronized `rusqlite::Connection` with WAL mode,
/// `foreign_keys = ON`, `busy_timeout = 5000`, and automatic versioned migrations.
#[derive(Clone, Debug)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, Clone)]
pub struct RegisterDeviceInput {
    pub mac: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub timezone: Option<String>,
    pub default_refresh_secs: u32,
    pub quiet_start_hour: Option<u8>,
    pub quiet_end_hour: Option<u8>,
    pub quiet_refresh_secs: u32,
}

impl RegisterDeviceInput {
    pub fn new(mac: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            mac: mac.into(),
            name: name.into(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            bit_depth: BitDepth::One,
            timezone: None,
            default_refresh_secs: DEFAULT_REFRESH_SECS,
            quiet_start_hour: None,
            quiet_end_hour: None,
            quiet_refresh_secs: DEFAULT_QUIET_REFRESH_SECS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisteredDevice {
    pub device: Device,
    pub api_key: String,
    pub playlist_id: String,
}

#[derive(Debug, Clone)]
pub struct UpdateDeviceSettingsInput {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TelemetryInput {
    pub device_id: String,
    pub battery_voltage: Option<f64>,
    pub rssi: Option<i32>,
    pub fw_version: Option<String>,
    pub screen_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatteryTelemetryOutcome {
    pub sample: DeviceTelemetrySample,
    pub battery_action: BatteryPinAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLogEntry {
    pub id: String,
    pub device_id: String,
    pub payload_json: String,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WakeResult {
    pub device: Device,
    pub decision: ScheduleDecision,
    pub screen: Option<Screen>,
}

#[derive(Debug, Clone)]
pub struct UpsertScreenInput {
    pub slug: String,
    pub title: String,
    pub kind: ScreenKind,
    pub preset_name: Option<String>,
    pub definition_json: String,
    pub data_json: String,
    pub auto_alert: bool,
    pub dither: DitherMode,
    pub bit_depth: BitDepth,
    pub author: RevisionAuthor,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRenderRecord {
    pub id: String,
    pub screen_id: String,
    pub content_hash: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub png_hash: String,
    pub rendered_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookAlertAction {
    None,
    Upserted(String),
    Cleared(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebhookPushResult {
    pub screen: Screen,
    pub auto_alert_action: WebhookAlertAction,
}

#[derive(Debug, Clone)]
pub struct UpsertAlertPinInput {
    pub device_id: Option<String>,
    pub key: String,
    pub title: String,
    pub message: String,
    pub severity: AlertSeverity,
    pub screen_id: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistWithItems {
    pub id: String,
    pub device_id: String,
    pub name: String,
    pub cursor_index: usize,
    pub updated_at: DateTime<Utc>,
    pub default_refresh_secs: u32,
    pub quiet_start_hour: Option<u8>,
    pub quiet_end_hour: Option<u8>,
    pub quiet_refresh_secs: u32,
    pub items: Vec<PlaylistItem>,
}

#[derive(Debug, Clone)]
pub struct SetPlaylistItemInput {
    pub screen_id: String,
    pub enabled: bool,
    pub start_hour: Option<u8>,
    pub end_hour: Option<u8>,
    pub days_mask: u8,
}

#[derive(Debug, Clone, Default)]
pub struct SetPlaylistInput {
    pub items: Vec<SetPlaylistItemInput>,
    pub quiet_window: Option<TimeWindow>,
    pub quiet_refresh_secs: Option<u32>,
    pub default_refresh_secs: Option<u32>,
}

impl Store {
    /// Opens a persistent SQLite database at `path`, applying pragmas and automatic migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| {
                StoreError::InvalidInput(format!(
                    "failed to create parent dir '{}': {e}",
                    parent.display()
                ))
            })?;
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// Opens an isolated in-memory SQLite database, applying pragmas and automatic migrations.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(mut conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;",
        )?;
        run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::LockPoisoned)
    }

    // -------------------------------------------------------------------------
    // Devices & Telemetry
    // -------------------------------------------------------------------------

    /// Registers a device, stores only SHA-256 of its generated API key (`INV-SEC-01`),
    /// and automatically creates its default playlist inside a `BEGIN IMMEDIATE` transaction.
    pub fn register_device(
        &self,
        input: RegisterDeviceInput,
        now: DateTime<Utc>,
    ) -> Result<RegisteredDevice, StoreError> {
        validate_dimensions(input.width, input.height)?;
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(StoreError::InvalidInput(
                "device name cannot be empty".to_owned(),
            ));
        }
        if name.chars().count() > 128 {
            return Err(StoreError::InvalidInput(
                "device name must be at most 128 characters".to_owned(),
            ));
        }
        let mac = normalize_mac(&input.mac);
        if mac.is_empty()
            || mac.len() > 64
            || !mac
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'-'))
        {
            return Err(StoreError::InvalidInput(
                "device MAC address must be 1..=64 hex/colon/hyphen characters".to_owned(),
            ));
        }
        let quiet = TimeWindow {
            start_hour: input.quiet_start_hour,
            end_hour: input.quiet_end_hour,
        };
        quiet.validate()?;
        if let Some(ref tz) = input.timezone {
            Tz::from_str(tz)
                .map_err(|_| StoreError::InvalidInput(format!("invalid IANA timezone '{tz}'")))?;
        }
        if input.default_refresh_secs == 0 || input.quiet_refresh_secs == 0 {
            return Err(StoreError::InvalidInput(
                "refresh intervals must be > 0 seconds".to_owned(),
            ));
        }

        let device_id = Uuid::new_v4().to_string();
        let playlist_id = Uuid::new_v4().to_string();
        let api_key = generate_secret_token("vlm_dev_");
        let api_key_hash = sha256_hex(api_key.as_bytes());
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE mac = ?1)",
            params![mac],
            |row| row.get(0),
        )?;
        if exists {
            return Err(StoreError::Conflict(format!(
                "device with MAC '{mac}' already exists"
            )));
        }

        let mut friendly_id = generate_friendly_id();
        for _ in 0..8 {
            let taken: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM devices WHERE friendly_id = ?1)",
                params![friendly_id],
                |row| row.get(0),
            )?;
            if !taken {
                break;
            }
            friendly_id = generate_friendly_id();
        }

        tx.execute(
            "INSERT INTO devices (
                id, mac, name, friendly_id, api_key_hash,
                width, height, bit_depth, timezone,
                default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                last_seen_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14)",
            params![
                device_id,
                mac,
                name,
                friendly_id,
                api_key_hash,
                i64::from(input.width),
                i64::from(input.height),
                i64::from(input.bit_depth.as_u8()),
                input.timezone,
                i64::from(input.default_refresh_secs),
                input.quiet_start_hour.map(i64::from),
                input.quiet_end_hour.map(i64::from),
                i64::from(input.quiet_refresh_secs),
                now_str,
            ],
        )?;

        tx.execute(
            "INSERT INTO playlists (id, device_id, name, cursor_index, updated_at)
             VALUES (?1, ?2, 'Default', 0, ?3)",
            params![playlist_id, device_id, now_str],
        )?;

        tx.commit()?;

        let device = Device {
            id: device_id,
            mac,
            name,
            friendly_id,
            width: input.width,
            height: input.height,
            bit_depth: input.bit_depth,
            timezone: input.timezone,
            default_refresh_secs: input.default_refresh_secs,
            quiet_start_hour: input.quiet_start_hour,
            quiet_end_hour: input.quiet_end_hour,
            quiet_refresh_secs: input.quiet_refresh_secs,
            last_seen_at: None,
            created_at: now,
        };

        Ok(RegisteredDevice {
            device,
            api_key,
            playlist_id,
        })
    }

    /// Idempotent pairing path for `GET /api/setup` while `VELLUM_ALLOW_DEVICE_SETUP=true`:
    /// if a device with `input.mac` already exists (e.g. pre-registered in `/ui/devices` or
    /// factory-reset), rotates its `api_key_hash` and returns the new one-time API key while
    /// preserving its name, display dimensions, bit depth, timezone, and playlist.
    pub fn register_or_repair_device(
        &self,
        input: RegisterDeviceInput,
        now: DateTime<Utc>,
    ) -> Result<RegisteredDevice, StoreError> {
        let mac = normalize_mac(&input.mac);
        if mac.is_empty()
            || mac.len() > 64
            || !mac
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'-'))
        {
            return Err(StoreError::InvalidInput(
                "device MAC address must be 1..=64 hex/colon/hyphen characters".to_owned(),
            ));
        }

        let existing = {
            let mut conn = self.lock()?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let found = tx
                .query_row(
                    "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                            default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                            last_seen_at, created_at
                     FROM devices
                     WHERE mac = ?1",
                    params![mac],
                    row_to_device,
                )
                .optional()?;
            if let Some(device) = found {
                let api_key = generate_secret_token("vlm_dev_");
                let api_key_hash = sha256_hex(api_key.as_bytes());
                tx.execute(
                    "UPDATE devices SET api_key_hash = ?1 WHERE id = ?2",
                    params![api_key_hash, device.id],
                )?;
                let playlist_id: String = tx.query_row(
                    "SELECT id FROM playlists WHERE device_id = ?1 LIMIT 1",
                    params![device.id],
                    |row| row.get(0),
                )?;
                tx.commit()?;
                Some(RegisteredDevice {
                    device,
                    api_key,
                    playlist_id,
                })
            } else {
                None
            }
        };

        if let Some(repaired) = existing {
            return Ok(repaired);
        }
        self.register_device(input, now)
    }

    /// Permanently deletes a device and its cascaded playlists, telemetry, and device-scoped alerts.
    pub fn delete_device(&self, device_id: &str) -> Result<String, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(name): Option<String> = tx
            .query_row(
                "SELECT name FROM devices WHERE id = ?1",
                params![device_id],
                |row| row.get(0),
            )
            .optional()?
        else {
            return Err(StoreError::NotFound(format!(
                "device '{device_id}' not found"
            )));
        };
        tx.execute("DELETE FROM devices WHERE id = ?1", params![device_id])?;
        tx.commit()?;
        Ok(name)
    }

    pub fn find_device_by_mac(&self, mac: &str) -> Result<Option<Device>, StoreError> {
        let normalized = normalize_mac(mac);
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                    default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                    last_seen_at, created_at
             FROM devices
             WHERE mac = ?1",
            params![normalized],
            row_to_device,
        )
        .optional()
        .map_err(StoreError::from)
    }

    pub fn get_device_by_id(&self, device_id: &str) -> Result<Option<Device>, StoreError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                    default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                    last_seen_at, created_at
             FROM devices
             WHERE id = ?1",
            params![device_id],
            row_to_device,
        )
        .optional()
        .map_err(StoreError::from)
    }

    /// Updates mutable display/identity settings for an existing device inside a `BEGIN IMMEDIATE`
    /// transaction. Passing `timezone: None` (or blank) resets the device to the server default.
    pub fn update_device_settings(
        &self,
        device_id: &str,
        input: UpdateDeviceSettingsInput,
    ) -> Result<Device, StoreError> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(StoreError::InvalidInput(
                "device name cannot be empty".to_owned(),
            ));
        }
        if name.chars().count() > 128 {
            return Err(StoreError::InvalidInput(
                "device name must be at most 128 characters".to_owned(),
            ));
        }
        validate_dimensions(input.width, input.height)?;
        let timezone = input
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref tz) = timezone {
            Tz::from_str(tz)
                .map_err(|_| StoreError::InvalidInput(format!("invalid IANA timezone '{tz}'")))?;
        }

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE devices
             SET name = ?1, width = ?2, height = ?3, bit_depth = ?4, timezone = ?5
             WHERE id = ?6",
            params![
                name,
                i64::from(input.width),
                i64::from(input.height),
                i64::from(input.bit_depth.as_u8()),
                timezone,
                device_id,
            ],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!(
                "device '{device_id}' not found"
            )));
        }
        let device = tx.query_row(
            "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                    default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                    last_seen_at, created_at
             FROM devices
             WHERE id = ?1",
            params![device_id],
            row_to_device,
        )?;
        tx.commit()?;
        Ok(device)
    }

    /// Authenticates a device using constant-time SHA-256 digest comparison (`INV-SEC-01`).
    ///
    /// If `optional_mac` is supplied, it MUST match the authenticated device's stored MAC
    /// (otherwise returns `StoreError::Unauthorized`).
    pub fn authenticate_device(
        &self,
        access_token: &str,
        optional_mac: Option<&str>,
    ) -> Result<Device, StoreError> {
        if access_token.is_empty() {
            return Err(StoreError::Unauthorized(
                "missing device access token".to_owned(),
            ));
        }
        let candidate_hash = sha256_hex(access_token.as_bytes());

        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                    default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                    last_seen_at, created_at, api_key_hash
             FROM devices",
        )?;
        let rows = stmt.query_map([], |row| {
            let device = row_to_device(row)?;
            let api_key_hash: String = row.get(14)?;
            Ok((device, api_key_hash))
        })?;

        let mut matched: Option<Device> = None;
        for row in rows {
            let (device, stored_hash) = row?;
            // Compare every stored hash in constant time without short-circuiting.
            if constant_time_eq_hex(&candidate_hash, &stored_hash) {
                matched = Some(device);
            }
        }

        let Some(device) = matched else {
            return Err(StoreError::Unauthorized(
                "invalid device access token".to_owned(),
            ));
        };

        if let Some(raw_mac) = optional_mac {
            let normalized = normalize_mac(raw_mac);
            if normalized != device.mac {
                return Err(StoreError::Unauthorized(
                    "device MAC header does not match authenticated device".to_owned(),
                ));
            }
        }

        Ok(device)
    }

    pub fn list_devices(&self) -> Result<Vec<Device>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                    default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                    last_seen_at, created_at
             FROM devices
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_device)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Records a telemetry sample and maintains the device's critical-battery alert pin
    /// using hysteresis (`INV-SCHED-07`) inside a single `BEGIN IMMEDIATE` transaction.
    pub fn record_telemetry_and_maintain_battery_pin(
        &self,
        input: TelemetryInput,
        critical_volts: f64,
        now: DateTime<Utc>,
    ) -> Result<BatteryTelemetryOutcome, StoreError> {
        let sample_id = Uuid::new_v4().to_string();
        let now_str = fmt_ts(now);
        let battery_key = format!("battery:{}", input.device_id);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let device_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id = ?1)",
            params![input.device_id],
            |row| row.get(0),
        )?;
        if !device_exists {
            return Err(StoreError::NotFound(format!(
                "device '{}' not found",
                input.device_id
            )));
        }

        tx.execute(
            "INSERT INTO device_telemetry (
                id, device_id, battery_voltage, rssi, fw_version, screen_id, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                sample_id,
                input.device_id,
                input.battery_voltage,
                input.rssi,
                input.fw_version,
                input.screen_id,
                now_str,
            ],
        )?;

        // Bound per-device telemetry growth to prevent unbounded SQLite bloat.
        tx.execute(
            "DELETE FROM device_telemetry
             WHERE device_id = ?1
               AND id NOT IN (
                   SELECT id FROM device_telemetry
                   WHERE device_id = ?1
                   ORDER BY recorded_at DESC, id DESC
                   LIMIT ?2
               )",
            params![input.device_id, MAX_TELEMETRY_ROWS_PER_DEVICE],
        )?;

        tx.execute(
            "UPDATE devices SET last_seen_at = ?1 WHERE id = ?2",
            params![now_str, input.device_id],
        )?;

        let has_active_battery_pin: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM alert_pins
                WHERE key = ?1
                  AND cleared_at IS NULL
                  AND (expires_at IS NULL OR expires_at > ?2)
             )",
            params![battery_key, now_str],
            |row| row.get(0),
        )?;

        let action = evaluate_battery_hysteresis(
            input.battery_voltage,
            critical_volts,
            has_active_battery_pin,
        );

        match action {
            BatteryPinAction::UpsertCriticalPin => {
                let volts = input.battery_voltage.unwrap_or(0.0);
                let pin_id = Uuid::new_v4().to_string();
                let expires_str = fmt_ts(now + Duration::hours(24));
                let message = format!(
                    "Critical battery voltage {:.2}V (threshold {:.2}V)",
                    volts, critical_volts
                );
                tx.execute(
                    "INSERT INTO alert_pins (
                        id, device_id, key, title, message, severity, screen_id,
                        expires_at, created_at, cleared_at
                     ) VALUES (?1, ?2, ?3, 'Low Battery', ?4, 'warn', NULL, ?5, ?6, NULL)
                     ON CONFLICT(key) DO UPDATE SET
                        device_id = excluded.device_id,
                        title = excluded.title,
                        message = excluded.message,
                        severity = excluded.severity,
                        screen_id = excluded.screen_id,
                        expires_at = excluded.expires_at,
                        created_at = excluded.created_at,
                        cleared_at = NULL",
                    params![
                        pin_id,
                        input.device_id,
                        battery_key,
                        message,
                        expires_str,
                        now_str,
                    ],
                )?;
            }
            BatteryPinAction::ClearCriticalPin => {
                tx.execute(
                    "UPDATE alert_pins SET cleared_at = ?1
                     WHERE key = ?2 AND cleared_at IS NULL",
                    params![now_str, battery_key],
                )?;
            }
            BatteryPinAction::None => {}
        }

        tx.commit()?;

        Ok(BatteryTelemetryOutcome {
            sample: DeviceTelemetrySample {
                id: sample_id,
                device_id: input.device_id,
                battery_voltage: input.battery_voltage,
                rssi: input.rssi,
                fw_version: input.fw_version,
                screen_id: input.screen_id,
                recorded_at: now,
            },
            battery_action: action,
        })
    }

    /// Appends a diagnostic log entry for `device_id`, trimming older entries so at most
    /// `max_entries` (typically [`DEFAULT_DEVICE_LOG_RING_SIZE`]) remain per device.
    pub fn append_device_log(
        &self,
        device_id: &str,
        payload_json: &str,
        now: DateTime<Utc>,
        max_entries: usize,
    ) -> Result<String, StoreError> {
        if max_entries == 0 {
            return Err(StoreError::InvalidInput(
                "max_entries must be >= 1".to_owned(),
            ));
        }
        // Validate JSON payload is well-formed JSON.
        let _: serde_json::Value = serde_json::from_str(payload_json)?;

        let log_id = Uuid::new_v4().to_string();
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let device_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id = ?1)",
            params![device_id],
            |row| row.get(0),
        )?;
        if !device_exists {
            return Err(StoreError::NotFound(format!(
                "device '{device_id}' not found"
            )));
        }

        tx.execute(
            "INSERT INTO device_logs (id, device_id, payload_json, recorded_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![log_id, device_id, payload_json, now_str],
        )?;

        tx.execute(
            "DELETE FROM device_logs
             WHERE device_id = ?1
               AND id NOT IN (
                   SELECT id FROM device_logs
                   WHERE device_id = ?1
                   ORDER BY recorded_at DESC, rowid DESC
                   LIMIT ?2
               )",
            params![device_id, max_entries as i64],
        )?;

        tx.commit()?;
        Ok(log_id)
    }

    pub fn list_device_logs(
        &self,
        device_id: &str,
        limit: usize,
    ) -> Result<Vec<DeviceLogEntry>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, device_id, payload_json, recorded_at
             FROM device_logs
             WHERE device_id = ?1
             ORDER BY recorded_at DESC, rowid DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![device_id, limit as i64], |row| {
            Ok(DeviceLogEntry {
                id: row.get(0)?,
                device_id: row.get(1)?,
                payload_json: row.get(2)?,
                recorded_at: parse_ts_col(row, 3)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn get_recent_telemetry(
        &self,
        device_id: &str,
        limit: usize,
    ) -> Result<Vec<DeviceTelemetrySample>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, device_id, battery_voltage, rssi, fw_version, screen_id, recorded_at
             FROM device_telemetry
             WHERE device_id = ?1
             ORDER BY recorded_at DESC, rowid DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![device_id, limit as i64], |row| {
            Ok(DeviceTelemetrySample {
                id: row.get(0)?,
                device_id: row.get(1)?,
                battery_voltage: row.get(2)?,
                rssi: row.get(3)?,
                fw_version: row.get(4)?,
                screen_id: row.get(5)?,
                recorded_at: parse_ts_col(row, 6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    // -------------------------------------------------------------------------
    // Smart Scheduler Wake Transaction (INV-SCHED-01..06)
    // -------------------------------------------------------------------------

    /// Evaluates the Smart Scheduler and atomically advances `playlists.cursor_index`
    /// inside a single `BEGIN IMMEDIATE` transaction (`INV-SCHED-05`).
    ///
    /// Resolves timezone from `device.timezone` -> `default_tz` -> `UTC`, delegates purely
    /// to `vellum_core::scheduler::evaluate_schedule`, updates `cursor_index` ONLY when
    /// not in `AlertOverride` or `FallbackEmpty`, updates `devices.last_seen_at`, and
    /// returns the decision plus the resolved `Screen` (if any).
    pub fn evaluate_and_advance_wake(
        &self,
        device_id: &str,
        now_utc: DateTime<Utc>,
        default_tz: &str,
    ) -> Result<WakeResult, StoreError> {
        let now_str = fmt_ts(now_utc);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut device = tx
            .query_row(
                "SELECT id, mac, name, friendly_id, width, height, bit_depth, timezone,
                        default_refresh_secs, quiet_start_hour, quiet_end_hour, quiet_refresh_secs,
                        last_seen_at, created_at
                 FROM devices
                 WHERE id = ?1",
                params![device_id],
                row_to_device,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("device '{device_id}' not found")))?;

        let tz = resolve_timezone(device.timezone.as_deref(), default_tz);
        let now_local = now_utc.with_timezone(&tz);

        let (playlist_id, cursor_index): (String, i64) = tx
            .query_row(
                "SELECT id, cursor_index FROM playlists WHERE device_id = ?1",
                params![device_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| {
                StoreError::NotFound(format!("playlist for device '{device_id}' not found"))
            })?;

        let playlist_items = {
            let mut stmt = tx.prepare(
                "SELECT id, playlist_id, screen_id, position, enabled, start_hour, end_hour, days_mask
                 FROM playlist_items
                 WHERE playlist_id = ?1
                 ORDER BY position ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![playlist_id], row_to_playlist_item)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let alert_pins = {
            let mut stmt = tx.prepare(
                "SELECT id, device_id, key, title, message, severity, screen_id,
                        expires_at, created_at, cleared_at
                 FROM alert_pins
                 WHERE cleared_at IS NULL
                   AND (expires_at IS NULL OR expires_at > ?1)
                   AND (device_id IS NULL OR device_id = ?2)
                 ORDER BY
                    CASE severity WHEN 'critical' THEN 2 WHEN 'warn' THEN 1 ELSE 0 END DESC,
                    (device_id IS NOT NULL) DESC,
                    created_at DESC,
                    id DESC",
            )?;
            let rows = stmt.query_map(params![now_str, device_id], row_to_alert_pin)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let input = ScheduleInput {
            device_id: device.id.clone(),
            now_local,
            default_refresh_secs: device.default_refresh_secs,
            quiet_window: TimeWindow {
                start_hour: device.quiet_start_hour,
                end_hour: device.quiet_end_hour,
            },
            quiet_refresh_secs: device.quiet_refresh_secs,
            cursor_index: usize::try_from(cursor_index).unwrap_or(0),
            playlist_items,
            alert_pins,
        };

        let decision = evaluate_schedule(&input);

        // Update cursor_index ONLY when not in AlertOverride or FallbackEmpty (INV-SCHED-02, INV-SCHED-04).
        if !matches!(
            decision.state,
            SchedulerState::AlertOverride | SchedulerState::FallbackEmpty
        ) {
            tx.execute(
                "UPDATE playlists SET cursor_index = ?1, updated_at = ?2 WHERE id = ?3",
                params![decision.next_cursor_index as i64, now_str, playlist_id],
            )?;
        }

        tx.execute(
            "UPDATE devices SET last_seen_at = ?1 WHERE id = ?2",
            params![now_str, device_id],
        )?;
        device.last_seen_at = Some(now_utc);

        let screen = match &decision.selection {
            ScheduleSelection::Screen { screen_id, .. } => query_screen_by_id(&tx, screen_id)?,
            ScheduleSelection::AlertPin(pin) => match pin.screen_id.as_deref() {
                Some(sid) => query_screen_by_id(&tx, sid)?,
                None => None,
            },
            ScheduleSelection::EmptyFallback => None,
        };

        tx.commit()?;

        Ok(WakeResult {
            device,
            decision,
            screen,
        })
    }

    // -------------------------------------------------------------------------
    // Screens & Revisions (INV-REV-01, INV-REV-02)
    // -------------------------------------------------------------------------

    /// Creates or updates a screen, computes `content_hash`, and appends a strictly
    /// monotonic `screen_revisions` snapshot (`INV-REV-01`).
    pub fn upsert_screen(
        &self,
        input: UpsertScreenInput,
        now: DateTime<Utc>,
    ) -> Result<Screen, StoreError> {
        validate_slug(&input.slug)?;
        let content_hash = compute_content_hash(
            input.kind,
            input.preset_name.as_deref(),
            &input.definition_json,
            &input.data_json,
            input.dither,
            input.bit_depth,
        );
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        struct ExistingScreenMeta {
            id: String,
            current_revision: i64,
            rendered_hash: Option<String>,
            rendered_at: Option<DateTime<Utc>>,
        }

        let existing = tx
            .query_row(
                "SELECT id, current_revision, rendered_hash, rendered_at
                 FROM screens
                 WHERE slug = ?1",
                params![input.slug],
                |row| {
                    Ok(ExistingScreenMeta {
                        id: row.get(0)?,
                        current_revision: row.get(1)?,
                        rendered_hash: row.get(2)?,
                        rendered_at: parse_opt_ts_col(row, 3)?,
                    })
                },
            )
            .optional()?;

        let (screen_id, next_rev, rendered_hash, rendered_at) = match existing {
            Some(meta) => {
                let next_rev = meta
                    .current_revision
                    .checked_add(1)
                    .ok_or_else(|| StoreError::InvalidInput("revision counter overflow".into()))?;
                tx.execute(
                    "UPDATE screens
                     SET title = ?1, kind = ?2, preset_name = ?3,
                         definition_json = ?4, data_json = ?5, auto_alert = ?6,
                         dither = ?7, bit_depth = ?8, current_revision = ?9,
                         content_hash = ?10, updated_at = ?11
                     WHERE id = ?12",
                    params![
                        input.title,
                        input.kind.as_str(),
                        input.preset_name,
                        input.definition_json,
                        input.data_json,
                        i64::from(input.auto_alert),
                        input.dither.as_str(),
                        i64::from(input.bit_depth.as_u8()),
                        next_rev,
                        content_hash,
                        now_str,
                        meta.id,
                    ],
                )?;
                (meta.id, next_rev, meta.rendered_hash, meta.rendered_at)
            }
            None => {
                let id = Uuid::new_v4().to_string();
                let next_rev = 1i64;
                tx.execute(
                    "INSERT INTO screens (
                        id, slug, title, kind, preset_name,
                        definition_json, data_json, auto_alert,
                        dither, bit_depth, current_revision,
                        content_hash, rendered_hash, rendered_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13)",
                    params![
                        id,
                        input.slug,
                        input.title,
                        input.kind.as_str(),
                        input.preset_name,
                        input.definition_json,
                        input.data_json,
                        i64::from(input.auto_alert),
                        input.dither.as_str(),
                        i64::from(input.bit_depth.as_u8()),
                        next_rev,
                        content_hash,
                        now_str,
                    ],
                )?;
                (id, next_rev, None, None)
            }
        };

        let rev_id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO screen_revisions (
                id, screen_id, revision, definition_json, data_json, author, note, created_at,
                kind, preset_name, dither, bit_depth
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                rev_id,
                screen_id,
                next_rev,
                input.definition_json,
                input.data_json,
                input.author.as_str(),
                input.note,
                now_str,
                input.kind.as_str(),
                input.preset_name,
                input.dither.as_str(),
                i64::from(input.bit_depth.as_u8()),
            ],
        )?;
        sources::sync_dependencies(&tx, &screen_id, input.kind, &input.definition_json)?;
        prune_screen_revisions_tx(&tx, &screen_id)?;

        tx.commit()?;

        Ok(Screen {
            id: screen_id,
            slug: input.slug,
            title: input.title,
            kind: input.kind,
            preset_name: input.preset_name,
            definition_json: input.definition_json,
            data_json: input.data_json,
            auto_alert: input.auto_alert,
            dither: input.dither,
            bit_depth: input.bit_depth,
            current_revision: next_rev,
            content_hash,
            rendered_hash,
            rendered_at,
            updated_at: now,
        })
    }

    /// Updates a screen's `data_json` via UI/MCP (`vellum_push_data`) and appends a new
    /// monotonic revision (`INV-REV-01`).
    pub fn push_screen_data(
        &self,
        slug: &str,
        data_json: &str,
        author: RevisionAuthor,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Screen, StoreError> {
        let _: serde_json::Value = serde_json::from_str(data_json)?;
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut screen = query_screen_by_slug(&tx, slug)?
            .ok_or_else(|| StoreError::NotFound(format!("screen '{slug}' not found")))?;

        let next_rev = screen
            .current_revision
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidInput("revision counter overflow".into()))?;
        let content_hash = compute_content_hash(
            screen.kind,
            screen.preset_name.as_deref(),
            &screen.definition_json,
            data_json,
            screen.dither,
            screen.bit_depth,
        );

        tx.execute(
            "UPDATE screens
             SET data_json = ?1, current_revision = ?2, content_hash = ?3, updated_at = ?4
             WHERE id = ?5",
            params![data_json, next_rev, content_hash, now_str, screen.id],
        )?;

        tx.execute(
            "INSERT INTO screen_revisions (
                id, screen_id, revision, definition_json, data_json, author, note, created_at,
                kind, preset_name, dither, bit_depth
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                Uuid::new_v4().to_string(),
                screen.id,
                next_rev,
                screen.definition_json,
                data_json,
                author.as_str(),
                note,
                now_str,
                screen.kind.as_str(),
                screen.preset_name,
                screen.dither.as_str(),
                i64::from(screen.bit_depth.as_u8()),
            ],
        )?;
        prune_screen_revisions_tx(&tx, &screen.id)?;

        tx.commit()?;

        screen.data_json = data_json.to_owned();
        screen.current_revision = next_rev;
        screen.content_hash = content_hash;
        screen.updated_at = now;
        Ok(screen)
    }

    pub fn get_screen_by_slug(&self, slug: &str) -> Result<Option<Screen>, StoreError> {
        let conn = self.lock()?;
        query_screen_by_slug(&conn, slug)
    }

    pub fn get_screen_by_id(&self, id: &str) -> Result<Option<Screen>, StoreError> {
        let conn = self.lock()?;
        query_screen_by_id(&conn, id)
    }

    pub fn list_screens(&self) -> Result<Vec<Screen>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, slug, title, kind, preset_name, definition_json, data_json,
                    auto_alert, dither, bit_depth, current_revision, content_hash,
                    rendered_hash, rendered_at, updated_at
             FROM screens
             ORDER BY slug ASC",
        )?;
        let rows = stmt.query_map([], row_to_screen)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn list_revisions(
        &self,
        screen_id: &str,
        limit: usize,
    ) -> Result<Vec<ScreenRevision>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, screen_id, revision, definition_json, data_json, author, note, created_at,
                    kind, preset_name, dither, bit_depth
             FROM screen_revisions
             WHERE screen_id = ?1
             ORDER BY revision DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![screen_id, limit as i64], row_to_revision)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Restores a screen to `target_revision` by appending a NEW strictly monotonic revision
    /// copying the target revision's `definition_json`, `data_json`, and metadata (`INV-REV-01`).
    pub fn rollback_screen(
        &self,
        slug: &str,
        target_revision: i64,
        author: RevisionAuthor,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Screen, StoreError> {
        let now_str = fmt_ts(now);
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut screen = query_screen_by_slug(&tx, slug)?
            .ok_or_else(|| StoreError::NotFound(format!("screen '{slug}' not found")))?;

        let target: ScreenRevision = tx
            .query_row(
                "SELECT id, screen_id, revision, definition_json, data_json, author, note, created_at,
                        kind, preset_name, dither, bit_depth
                 FROM screen_revisions
                 WHERE screen_id = ?1 AND revision = ?2",
                params![screen.id, target_revision],
                row_to_revision,
            )
            .optional()?
            .ok_or_else(|| {
                StoreError::NotFound(format!(
                    "revision {target_revision} for screen '{slug}' not found"
                ))
            })?;

        let restored_kind = target.kind.unwrap_or(screen.kind);
        let restored_preset = if target.kind.is_some() {
            target.preset_name.clone()
        } else {
            screen.preset_name.clone()
        };
        let restored_dither = target.dither.unwrap_or(screen.dither);
        let restored_bit_depth = target.bit_depth.unwrap_or(screen.bit_depth);

        let next_rev = screen
            .current_revision
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidInput("revision counter overflow".into()))?;
        let content_hash = compute_content_hash(
            restored_kind,
            restored_preset.as_deref(),
            &target.definition_json,
            &target.data_json,
            restored_dither,
            restored_bit_depth,
        );
        let effective_note =
            note.or_else(|| Some(format!("Rollback to revision {target_revision}")));

        tx.execute(
            "UPDATE screens
             SET kind = ?1, preset_name = ?2, dither = ?3, bit_depth = ?4,
                 definition_json = ?5, data_json = ?6, current_revision = ?7,
                 content_hash = ?8, updated_at = ?9
             WHERE id = ?10",
            params![
                restored_kind.as_str(),
                restored_preset,
                restored_dither.as_str(),
                i64::from(restored_bit_depth.as_u8()),
                target.definition_json,
                target.data_json,
                next_rev,
                content_hash,
                now_str,
                screen.id,
            ],
        )?;

        tx.execute(
            "INSERT INTO screen_revisions (
                id, screen_id, revision, definition_json, data_json, author, note, created_at,
                kind, preset_name, dither, bit_depth
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                Uuid::new_v4().to_string(),
                screen.id,
                next_rev,
                target.definition_json,
                target.data_json,
                author.as_str(),
                effective_note,
                now_str,
                restored_kind.as_str(),
                restored_preset,
                restored_dither.as_str(),
                i64::from(restored_bit_depth.as_u8()),
            ],
        )?;
        sources::sync_dependencies(&tx, &screen.id, restored_kind, &target.definition_json)?;
        prune_screen_revisions_tx(&tx, &screen.id)?;

        tx.commit()?;

        screen.kind = restored_kind;
        screen.preset_name = restored_preset;
        screen.dither = restored_dither;
        screen.bit_depth = restored_bit_depth;
        screen.definition_json = target.definition_json;
        screen.data_json = target.data_json;
        screen.current_revision = next_rev;
        screen.content_hash = content_hash;
        screen.updated_at = now;
        Ok(screen)
    }

    /// Deletes a screen by `slug`. Rejects with `StoreError::Conflict` if the screen is
    /// the sole enabled item in any device playlist unless `force == true` (`INV-REV-02`).
    pub fn delete_screen(&self, slug: &str, force: bool) -> Result<(), StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let screen_id: String = tx
            .query_row(
                "SELECT id FROM screens WHERE slug = ?1",
                params![slug],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("screen '{slug}' not found")))?;

        if !force {
            let blocking_device: Option<String> = tx
                .query_row(
                    "SELECT p.device_id
                     FROM playlists p
                     WHERE EXISTS (
                         SELECT 1 FROM playlist_items pi
                         WHERE pi.playlist_id = p.id
                           AND pi.screen_id = ?1
                           AND pi.enabled = 1
                     )
                     AND NOT EXISTS (
                         SELECT 1 FROM playlist_items pi2
                         WHERE pi2.playlist_id = p.id
                           AND pi2.screen_id != ?1
                           AND pi2.enabled = 1
                     )
                     LIMIT 1",
                    params![screen_id],
                    |row| row.get(0),
                )
                .optional()?;

            if let Some(dev_id) = blocking_device {
                return Err(StoreError::Conflict(format!(
                    "screen '{slug}' is the sole enabled playlist item for device '{dev_id}'; pass force=true to delete"
                )));
            }
        }

        let now_str = fmt_ts(Utc::now());
        // Clear any active webhook auto-alert and revoke webhook tokens scoped to this screen
        // so deleted screens never leave orphaned alerts pinning devices or dangling tokens.
        let webhook_alert_key = format!("webhook:{slug}");
        tx.execute(
            "UPDATE alert_pins SET cleared_at = ?1
             WHERE key = ?2 AND cleared_at IS NULL",
            params![now_str, webhook_alert_key],
        )?;
        tx.execute(
            "UPDATE tokens SET revoked_at = ?1
             WHERE scope = 'webhook' AND screen_slug = ?2 AND revoked_at IS NULL",
            params![now_str, slug],
        )?;
        tx.execute("DELETE FROM screens WHERE id = ?1", params![screen_id])?;
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Multi-Resolution PNG Cache
    // -------------------------------------------------------------------------

    pub fn get_cached_render(
        &self,
        screen_id: &str,
        content_hash: &str,
        width: u32,
        height: u32,
        bit_depth: BitDepth,
    ) -> Result<Option<ScreenRenderRecord>, StoreError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, screen_id, content_hash, width, height, bit_depth, png_hash, rendered_at
             FROM screen_renders
             WHERE screen_id = ?1
               AND content_hash = ?2
               AND width = ?3
               AND height = ?4
               AND bit_depth = ?5",
            params![
                screen_id,
                content_hash,
                i64::from(width),
                i64::from(height),
                i64::from(bit_depth.as_u8()),
            ],
            |row| {
                let bd: u8 = row.get(5)?;
                Ok(ScreenRenderRecord {
                    id: row.get(0)?,
                    screen_id: row.get(1)?,
                    content_hash: row.get(2)?,
                    width: row.get::<_, i64>(3)? as u32,
                    height: row.get::<_, i64>(4)? as u32,
                    bit_depth: BitDepth::from_u8(bd).map_err(|_| {
                        rusqlite::Error::InvalidColumnType(
                            5,
                            "bit_depth".to_owned(),
                            rusqlite::types::Type::Integer,
                        )
                    })?,
                    png_hash: row.get(6)?,
                    rendered_at: parse_ts_col(row, 7)?,
                })
            },
        )
        .optional()
        .map_err(StoreError::from)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_cached_render(
        &self,
        screen_id: &str,
        content_hash: &str,
        width: u32,
        height: u32,
        bit_depth: BitDepth,
        png_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<ScreenRenderRecord, StoreError> {
        validate_dimensions(width, height)?;
        let id = Uuid::new_v4().to_string();
        let now_str = fmt_ts(now);

        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO screen_renders (
                id, screen_id, content_hash, width, height, bit_depth, png_hash, rendered_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(screen_id, content_hash, width, height, bit_depth) DO UPDATE SET
                png_hash = excluded.png_hash,
                rendered_at = excluded.rendered_at",
            params![
                id,
                screen_id,
                content_hash,
                i64::from(width),
                i64::from(height),
                i64::from(bit_depth.as_u8()),
                png_hash,
                now_str,
            ],
        )?;

        let stored_id: String = conn.query_row(
            "SELECT id FROM screen_renders
             WHERE screen_id = ?1 AND content_hash = ?2
               AND width = ?3 AND height = ?4 AND bit_depth = ?5",
            params![
                screen_id,
                content_hash,
                i64::from(width),
                i64::from(height),
                i64::from(bit_depth.as_u8()),
            ],
            |row| row.get(0),
        )?;

        Ok(ScreenRenderRecord {
            id: stored_id,
            screen_id: screen_id.to_owned(),
            content_hash: content_hash.to_owned(),
            width,
            height,
            bit_depth,
            png_hash: png_hash.to_owned(),
            rendered_at: now,
        })
    }

    pub fn update_default_rendered_hash(
        &self,
        screen_id: &str,
        png_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE screens SET rendered_hash = ?1, rendered_at = ?2 WHERE id = ?3",
            params![png_hash, now_str, screen_id],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!(
                "screen '{screen_id}' not found"
            )));
        }
        Ok(())
    }

    /// Updates `screens.rendered_hash` only when `screens.content_hash` still matches
    /// `expected_content_hash`, preventing a slower concurrent render from overwriting a
    /// newer revision's hash.
    pub fn update_default_rendered_hash_if_content_matches(
        &self,
        screen_id: &str,
        expected_content_hash: &str,
        png_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE screens SET rendered_hash = ?1, rendered_at = ?2
             WHERE id = ?3 AND content_hash = ?4",
            params![png_hash, now_str, screen_id, expected_content_hash],
        )?;
        Ok(changed > 0)
    }

    /// Removes `screen_renders` rows whose `content_hash` no longer matches any live screen's
    /// current `content_hash`, and returns the set of all still-referenced `png_hash` digests
    /// (across `screens.rendered_hash` and live `screen_renders`) for disk cache sweeping.
    pub fn prune_stale_renders_and_collect_live_hashes(
        &self,
    ) -> Result<HashSet<String>, StoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM screen_renders
             WHERE NOT EXISTS (
                 SELECT 1 FROM screens s
                 WHERE s.id = screen_renders.screen_id
                   AND s.content_hash = screen_renders.content_hash
             )",
            [],
        )?;

        let mut live = HashSet::new();
        {
            let mut stmt = tx.prepare(
                "SELECT rendered_hash FROM screens WHERE rendered_hash IS NOT NULL
                 UNION
                 SELECT png_hash FROM screen_renders",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for r in rows {
                live.insert(r?);
            }
        }
        tx.commit()?;
        Ok(live)
    }

    /// Atomically updates a preset screen's `data_json` in place only if `slug` still points to
    /// `ScreenKind::Preset` with `preset_name == Some(expected_preset)`, preventing a TOCTOU race
    /// if an operator repurposes a built-in slug concurrently with a background poller.
    pub fn apply_webhook_push_if_preset(
        &self,
        slug: &str,
        expected_preset: &str,
        data_json: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WebhookPushResult>, StoreError> {
        let payload: serde_json::Value = serde_json::from_str(data_json)?;
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut screen) = query_screen_by_slug(&tx, slug)? else {
            tx.commit()?;
            return Ok(None);
        };
        if screen.kind != ScreenKind::Preset
            || screen.preset_name.as_deref() != Some(expected_preset)
        {
            tx.commit()?;
            return Ok(None);
        }

        let content_hash = compute_content_hash(
            screen.kind,
            screen.preset_name.as_deref(),
            &screen.definition_json,
            data_json,
            screen.dither,
            screen.bit_depth,
        );
        tx.execute(
            "UPDATE screens SET data_json = ?1, content_hash = ?2, updated_at = ?3 WHERE id = ?4",
            params![data_json, content_hash, now_str, screen.id],
        )?;
        let auto_alert_action = apply_webhook_auto_alert_tx(&tx, &screen, &payload, &now_str)?;
        tx.commit()?;

        screen.data_json = data_json.to_owned();
        screen.content_hash = content_hash;
        screen.updated_at = now;
        Ok(Some(WebhookPushResult {
            screen,
            auto_alert_action,
        }))
    }

    // -------------------------------------------------------------------------
    // Webhooks (INV-WH-01, INV-REV-01)
    // -------------------------------------------------------------------------

    /// Updates `screens.data_json` and `screens.content_hash` in place WITHOUT appending
    /// a `screen_revisions` row (`INV-REV-01`). Computes `content_hash` inside the
    /// `BEGIN IMMEDIATE` transaction from the locked screen row to prevent TOCTOU races.
    ///
    /// If `screen.auto_alert == true` and `data_json["down_count"]` is present:
    /// - `down_count > 0` upserts ONLY `key = "webhook:<slug>"`.
    /// - `down_count == 0` clears ONLY `key = "webhook:<slug>"` (`INV-WH-01`).
    pub fn apply_webhook_push(
        &self,
        slug: &str,
        data_json: &str,
        now: DateTime<Utc>,
    ) -> Result<WebhookPushResult, StoreError> {
        let payload: serde_json::Value = serde_json::from_str(data_json)?;
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut screen = query_screen_by_slug(&tx, slug)?
            .ok_or_else(|| StoreError::NotFound(format!("screen '{slug}' not found")))?;

        let content_hash = compute_content_hash(
            screen.kind,
            screen.preset_name.as_deref(),
            &screen.definition_json,
            data_json,
            screen.dither,
            screen.bit_depth,
        );

        tx.execute(
            "UPDATE screens SET data_json = ?1, content_hash = ?2, updated_at = ?3 WHERE id = ?4",
            params![data_json, content_hash, now_str, screen.id],
        )?;

        let auto_alert_action = apply_webhook_auto_alert_tx(&tx, &screen, &payload, &now_str)?;

        tx.commit()?;

        screen.data_json = data_json.to_owned();
        screen.content_hash = content_hash;
        screen.updated_at = now;

        Ok(WebhookPushResult {
            screen,
            auto_alert_action,
        })
    }

    // -------------------------------------------------------------------------
    // Alerts & Playlists
    // -------------------------------------------------------------------------

    pub fn upsert_alert_pin(
        &self,
        input: UpsertAlertPinInput,
        now: DateTime<Utc>,
    ) -> Result<AlertPin, StoreError> {
        let key_trimmed = input.key.trim();
        if key_trimmed.is_empty() {
            return Err(StoreError::InvalidInput(
                "alert pin key cannot be empty".to_owned(),
            ));
        }
        let lower_key = key_trimmed.to_ascii_lowercase();
        if lower_key.starts_with("webhook:") || lower_key.starts_with("battery:") {
            return Err(StoreError::InvalidInput(
                "alert pin keys starting with 'webhook:' or 'battery:' are reserved for system alerts"
                    .to_owned(),
            ));
        }
        let pin_id = Uuid::new_v4().to_string();
        let now_str = fmt_ts(now);
        let expires_str = input.expires_at.map(fmt_ts);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "INSERT INTO alert_pins (
                id, device_id, key, title, message, severity, screen_id,
                expires_at, created_at, cleared_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)
             ON CONFLICT(key) DO UPDATE SET
                device_id = excluded.device_id,
                title = excluded.title,
                message = excluded.message,
                severity = excluded.severity,
                screen_id = excluded.screen_id,
                expires_at = excluded.expires_at,
                created_at = excluded.created_at,
                cleared_at = NULL",
            params![
                pin_id,
                input.device_id,
                input.key,
                input.title,
                input.message,
                input.severity.as_str(),
                input.screen_id,
                expires_str,
                now_str,
            ],
        )?;

        let stored = tx.query_row(
            "SELECT id, device_id, key, title, message, severity, screen_id,
                    expires_at, created_at, cleared_at
             FROM alert_pins
             WHERE key = ?1",
            params![input.key],
            row_to_alert_pin,
        )?;

        tx.commit()?;
        Ok(stored)
    }

    pub fn clear_alert_pin(&self, key: &str, now: DateTime<Utc>) -> Result<bool, StoreError> {
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE alert_pins SET cleared_at = ?1 WHERE key = ?2 AND cleared_at IS NULL",
            params![now_str, key],
        )?;
        Ok(changed > 0)
    }

    /// Lists all active, unexpired alert pins in deterministic tie-break order (`INV-SCHED-03`).
    pub fn list_active_alerts(
        &self,
        device_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Vec<AlertPin>, StoreError> {
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        if let Some(did) = device_id {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, key, title, message, severity, screen_id,
                        expires_at, created_at, cleared_at
                 FROM alert_pins
                 WHERE cleared_at IS NULL
                   AND (expires_at IS NULL OR expires_at > ?1)
                   AND (device_id IS NULL OR device_id = ?2)
                 ORDER BY
                    CASE severity WHEN 'critical' THEN 2 WHEN 'warn' THEN 1 ELSE 0 END DESC,
                    (device_id IS NOT NULL) DESC,
                    created_at DESC,
                    id DESC",
            )?;
            let rows = stmt.query_map(params![now_str, did], row_to_alert_pin)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::from)
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, device_id, key, title, message, severity, screen_id,
                        expires_at, created_at, cleared_at
                 FROM alert_pins
                 WHERE cleared_at IS NULL
                   AND (expires_at IS NULL OR expires_at > ?1)
                 ORDER BY
                    CASE severity WHEN 'critical' THEN 2 WHEN 'warn' THEN 1 ELSE 0 END DESC,
                    (device_id IS NOT NULL) DESC,
                    created_at DESC,
                    id DESC",
            )?;
            let rows = stmt.query_map(params![now_str], row_to_alert_pin)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::from)
        }
    }

    pub fn get_playlist(&self, device_id: &str) -> Result<PlaylistWithItems, StoreError> {
        let conn = self.lock()?;
        query_playlist_with_items(&conn, device_id)
    }

    /// Replaces a device's playlist items (and optionally quiet-hours/default refresh settings),
    /// rejecting any single-null or out-of-range `TimeWindow` (`INV-SCHED-04`).
    pub fn set_playlist(
        &self,
        device_id: &str,
        input: SetPlaylistInput,
        now: DateTime<Utc>,
    ) -> Result<PlaylistWithItems, StoreError> {
        for item in &input.items {
            let win = TimeWindow {
                start_hour: item.start_hour,
                end_hour: item.end_hour,
            };
            win.validate()?;
            if item.days_mask > 0x7F {
                return Err(StoreError::InvalidInput(format!(
                    "days_mask {} exceeds 7-bit range 0..=127",
                    item.days_mask
                )));
            }
        }
        if let Some(quiet) = input.quiet_window {
            quiet.validate()?;
        }
        if input.default_refresh_secs == Some(0) || input.quiet_refresh_secs == Some(0) {
            return Err(StoreError::InvalidInput(
                "refresh intervals must be > 0 seconds".to_owned(),
            ));
        }

        let now_str = fmt_ts(now);
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let playlist_id: String = tx
            .query_row(
                "SELECT id FROM playlists WHERE device_id = ?1",
                params![device_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                StoreError::NotFound(format!("playlist for device '{device_id}' not found"))
            })?;

        if let Some(quiet) = input.quiet_window {
            tx.execute(
                "UPDATE devices SET quiet_start_hour = ?1, quiet_end_hour = ?2 WHERE id = ?3",
                params![
                    quiet.start_hour.map(i64::from),
                    quiet.end_hour.map(i64::from),
                    device_id,
                ],
            )?;
        }
        if let Some(quiet_secs) = input.quiet_refresh_secs {
            tx.execute(
                "UPDATE devices SET quiet_refresh_secs = ?1 WHERE id = ?2",
                params![i64::from(quiet_secs), device_id],
            )?;
        }
        if let Some(default_secs) = input.default_refresh_secs {
            tx.execute(
                "UPDATE devices SET default_refresh_secs = ?1 WHERE id = ?2",
                params![i64::from(default_secs), device_id],
            )?;
        }

        tx.execute(
            "DELETE FROM playlist_items WHERE playlist_id = ?1",
            params![playlist_id],
        )?;

        for (idx, item) in input.items.iter().enumerate() {
            let screen_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM screens WHERE id = ?1)",
                params![item.screen_id],
                |row| row.get(0),
            )?;
            if !screen_exists {
                return Err(StoreError::NotFound(format!(
                    "screen '{}' not found",
                    item.screen_id
                )));
            }
            tx.execute(
                "INSERT INTO playlist_items (
                    id, playlist_id, screen_id, position, enabled, start_hour, end_hour, days_mask
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    Uuid::new_v4().to_string(),
                    playlist_id,
                    item.screen_id,
                    idx as i64,
                    i64::from(item.enabled),
                    item.start_hour.map(i64::from),
                    item.end_hour.map(i64::from),
                    i64::from(item.days_mask),
                ],
            )?;
        }

        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now_str, playlist_id],
        )?;

        let result = query_playlist_with_items(&tx, device_id)?;
        tx.commit()?;
        Ok(result)
    }

    // -------------------------------------------------------------------------
    // Scoped Tokens (INV-SEC-01)
    // -------------------------------------------------------------------------

    /// Creates a scoped token (`mcp`, `webhook` scoped to `screen_slug`, or `admin`).
    /// Only the SHA-256 hash is persisted in SQLite (`INV-SEC-01`).
    pub fn create_token(
        &self,
        name: &str,
        scope: TokenScope,
        screen_slug: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<CreatedToken, StoreError> {
        if name.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "token name cannot be empty".to_owned(),
            ));
        }
        match (scope, screen_slug) {
            (TokenScope::Source, Some(name)) => vellum_core::bindings::validate_source_name(name)?,
            (TokenScope::Source, None) => {
                return Err(StoreError::InvalidInput(
                    "source tokens require a source name".into(),
                ));
            }
            (TokenScope::Webhook, Some(slug)) => validate_slug(slug)?,
            (TokenScope::Webhook, None) => {
                return Err(StoreError::InvalidInput(
                    "webhook tokens require screen_slug".to_owned(),
                ));
            }
            (_, Some(_)) => {
                return Err(StoreError::InvalidInput(
                    "screen_slug is only permitted for webhook tokens".to_owned(),
                ));
            }
            (_, None) => {}
        }

        let id = Uuid::new_v4().to_string();
        let prefix = match scope {
            TokenScope::Mcp => "vlm_mcp_",
            TokenScope::Webhook => "vlm_wh_",
            TokenScope::Source => "vlm_src_",
            TokenScope::Admin => "vlm_adm_",
        };
        let plaintext_token = generate_secret_token(prefix);
        let token_hash = sha256_hex(plaintext_token.as_bytes());
        let now_str = fmt_ts(now);

        let conn = self.lock()?;
        if scope == TokenScope::Source
            && !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE name=?1)",
                params![screen_slug],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(StoreError::NotFound("unknown source".into()));
        }
        conn.execute(
            "INSERT INTO tokens (id, name, scope, screen_slug, token_hash, last_used_at, created_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, NULL)",
            params![id, name, scope.as_str(), screen_slug, token_hash, now_str],
        )?;

        Ok(CreatedToken {
            record: TokenRecord {
                id,
                name: name.to_owned(),
                scope,
                screen_slug: screen_slug.map(str::to_owned),
                last_used_at: None,
                created_at: now,
                revoked_at: None,
            },
            plaintext_token,
        })
    }

    /// Verifies a scoped token using constant-time SHA-256 comparison (`INV-SEC-01`).
    /// For `TokenScope::Webhook`, `expected_screen_slug` MUST match `tokens.screen_slug`.
    pub fn verify_token(
        &self,
        plaintext_token: &str,
        expected_scope: TokenScope,
        expected_screen_slug: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<TokenRecord, StoreError> {
        if plaintext_token.is_empty() {
            return Err(StoreError::Unauthorized("missing bearer token".to_owned()));
        }
        if matches!(expected_scope, TokenScope::Webhook | TokenScope::Source)
            && expected_screen_slug.is_none()
        {
            return Err(StoreError::Unauthorized(
                "webhook verification requires screen_slug".to_owned(),
            ));
        }

        let candidate_hash = sha256_hex(plaintext_token.as_bytes());
        let now_str = fmt_ts(now);

        // Read candidates first without acquiring a write lock on invalid tokens.
        let conn = self.lock()?;
        let candidates: Vec<(TokenRecord, String)> = {
            let mut stmt = conn.prepare(
                "SELECT id, name, scope, screen_slug, last_used_at, created_at, revoked_at, token_hash
                 FROM tokens
                 WHERE scope = ?1 AND revoked_at IS NULL",
            )?;
            let rows = stmt.query_map(params![expected_scope.as_str()], |row| {
                let rec = row_to_token(row)?;
                let hash: String = row.get(7)?;
                Ok((rec, hash))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let mut matched: Option<TokenRecord> = None;
        for (record, stored_hash) in candidates {
            let hash_matches = constant_time_eq_hex(&candidate_hash, &stored_hash);
            let slug_matches = match expected_scope {
                TokenScope::Webhook | TokenScope::Source => {
                    record.screen_slug.as_deref() == expected_screen_slug
                }
                _ => true,
            };
            if hash_matches && slug_matches {
                matched = Some(record);
            }
        }

        let Some(mut record) = matched else {
            return Err(StoreError::Unauthorized(
                "invalid or revoked token".to_owned(),
            ));
        };

        let updated = conn.execute(
            "UPDATE tokens SET last_used_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now_str, record.id],
        )?;
        if updated == 0 {
            return Err(StoreError::Unauthorized(
                "invalid or revoked token".to_owned(),
            ));
        }

        record.last_used_at = Some(now);
        Ok(record)
    }

    pub fn revoke_token(&self, token_id: &str, now: DateTime<Utc>) -> Result<bool, StoreError> {
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now_str, token_id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_tokens(&self) -> Result<Vec<TokenRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, scope, screen_slug, last_used_at, created_at, revoked_at
             FROM tokens
             ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_token)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    // -------------------------------------------------------------------------
    // OIDC Pending Auth & Sessions (INV-SEC-01, INV-SEC-03)
    // -------------------------------------------------------------------------

    /// Persists a single-use OIDC PKCE/state/nonce record hashed by SHA-256 of `plaintext_state`.
    pub fn insert_pending_auth(
        &self,
        plaintext_state: &str,
        nonce: &str,
        pkce_verifier: &str,
        redirect_to: &str,
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<PendingOidcAuth, StoreError> {
        if plaintext_state.is_empty() || nonce.is_empty() || pkce_verifier.is_empty() {
            return Err(StoreError::InvalidInput(
                "OIDC state, nonce, and pkce_verifier must be non-empty".to_owned(),
            ));
        }
        let state_hash = sha256_hex(plaintext_state.as_bytes());
        let now_str = fmt_ts(now);
        let exp_str = fmt_ts(expires_at);

        let conn = self.lock()?;
        // Opportunistically prune expired rows and bound pending table growth.
        conn.execute(
            "DELETE FROM oidc_pending_auth WHERE expires_at <= ?1",
            params![now_str],
        )?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM oidc_pending_auth", [], |row| {
            row.get(0)
        })?;
        if count >= MAX_PENDING_AUTH_ROWS {
            return Err(StoreError::Conflict("login capacity reached".into()));
        }
        conn.execute(
            "INSERT INTO oidc_pending_auth (
                state_hash, nonce, pkce_verifier, redirect_to, expires_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                state_hash,
                nonce,
                pkce_verifier,
                redirect_to,
                exp_str,
                now_str
            ],
        )?;

        Ok(PendingOidcAuth {
            state_hash,
            nonce: nonce.to_owned(),
            pkce_verifier: pkce_verifier.to_owned(),
            redirect_to: redirect_to.to_owned(),
            expires_at,
            created_at: now,
        })
    }

    /// Atomically consumes a single-use `oidc_pending_auth` row inside `BEGIN IMMEDIATE`
    /// using constant-time state hash verification (`INV-SEC-03`).
    pub fn consume_pending_auth(
        &self,
        plaintext_state: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PendingOidcAuth>, StoreError> {
        if plaintext_state.is_empty() {
            return Ok(None);
        }
        let candidate_hash = sha256_hex(plaintext_state.as_bytes());
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Opportunistically prune expired pending auth entries.
        tx.execute(
            "DELETE FROM oidc_pending_auth WHERE expires_at <= ?1",
            params![now_str],
        )?;

        let rows: Vec<PendingOidcAuth> = {
            let mut stmt = tx.prepare(
                "SELECT state_hash, nonce, pkce_verifier, redirect_to, expires_at, created_at
                 FROM oidc_pending_auth
                 WHERE expires_at > ?1",
            )?;
            let mapped = stmt.query_map(params![now_str], |row| {
                Ok(PendingOidcAuth {
                    state_hash: row.get(0)?,
                    nonce: row.get(1)?,
                    pkce_verifier: row.get(2)?,
                    redirect_to: row.get(3)?,
                    expires_at: parse_ts_col(row, 4)?,
                    created_at: parse_ts_col(row, 5)?,
                })
            })?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let mut matched: Option<PendingOidcAuth> = None;
        for row in rows {
            if constant_time_eq_hex(&candidate_hash, &row.state_hash) {
                matched = Some(row);
            }
        }

        if let Some(ref pending) = matched {
            let deleted = tx.execute(
                "DELETE FROM oidc_pending_auth WHERE state_hash = ?1",
                params![pending.state_hash],
            )?;
            if deleted != 1 {
                tx.commit()?;
                return Ok(None);
            }
        }

        tx.commit()?;
        Ok(matched)
    }

    /// Creates an OIDC session, storing only SHA-256 of the opaque CSPRNG cookie token (`INV-SEC-01`, `INV-SEC-03`).
    pub fn create_session(
        &self,
        subject: &str,
        email: Option<&str>,
        name: Option<&str>,
        groups: &[String],
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<CreatedSession, StoreError> {
        let id = Uuid::new_v4().to_string();
        let plaintext_token = generate_secret_token("vlm_ses_");
        let token_hash = sha256_hex(plaintext_token.as_bytes());
        let groups_json = serde_json::to_string(groups)?;
        let now_str = fmt_ts(now);
        let exp_str = fmt_ts(expires_at);

        let conn = self.lock()?;
        let _ = conn.execute(
            "DELETE FROM oidc_sessions WHERE expires_at <= ?1",
            params![now_str],
        );
        conn.execute(
            "INSERT INTO oidc_sessions (
                id, token_hash, subject, email, name, groups_json, expires_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                token_hash,
                subject,
                email,
                name,
                groups_json,
                exp_str,
                now_str
            ],
        )?;

        Ok(CreatedSession {
            session: OidcSession {
                id,
                subject: subject.to_owned(),
                email: email.map(str::to_owned),
                name: name.map(str::to_owned),
                groups: groups.to_vec(),
                expires_at,
                created_at: now,
            },
            plaintext_token,
        })
    }

    /// Looks up an unexpired session by constant-time comparison against `oidc_sessions.token_hash`.
    pub fn get_valid_session(
        &self,
        plaintext_token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<OidcSession>, StoreError> {
        if plaintext_token.is_empty() {
            return Ok(None);
        }
        let candidate_hash = sha256_hex(plaintext_token.as_bytes());
        let now_str = fmt_ts(now);

        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, token_hash, subject, email, name, groups_json, expires_at, created_at
             FROM oidc_sessions
             WHERE expires_at > ?1",
        )?;
        let rows = stmt.query_map(params![now_str], |row| {
            let token_hash: String = row.get(1)?;
            let groups_json: String = row.get(5)?;
            let groups: Vec<String> = serde_json::from_str(&groups_json).map_err(|_| {
                rusqlite::Error::InvalidColumnType(
                    5,
                    "groups_json".to_owned(),
                    rusqlite::types::Type::Text,
                )
            })?;
            Ok((
                OidcSession {
                    id: row.get(0)?,
                    subject: row.get(2)?,
                    email: row.get(3)?,
                    name: row.get(4)?,
                    groups,
                    expires_at: parse_ts_col(row, 6)?,
                    created_at: parse_ts_col(row, 7)?,
                },
                token_hash,
            ))
        })?;

        let mut matched: Option<OidcSession> = None;
        for row in rows {
            let (session, stored_hash) = row?;
            if constant_time_eq_hex(&candidate_hash, &stored_hash) {
                matched = Some(session);
            }
        }
        Ok(matched)
    }

    pub fn delete_session(&self, plaintext_token: &str) -> Result<bool, StoreError> {
        if plaintext_token.is_empty() {
            return Ok(false);
        }
        let candidate_hash = sha256_hex(plaintext_token.as_bytes());
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM oidc_sessions WHERE token_hash = ?1",
            params![candidate_hash],
        )?;
        Ok(changed > 0)
    }

    // -------------------------------------------------------------------------
    // MCP OAuth 2.1 (RFC 7591 DCR, Single-Use PKCE Codes, Scoped Tokens)
    // -------------------------------------------------------------------------

    pub fn register_oauth_client(
        &self,
        client_name: &str,
        redirect_uris: &[String],
        now: DateTime<Utc>,
    ) -> Result<OAuthClient, StoreError> {
        let name = client_name.trim();
        if name.is_empty() || name.len() > 128 {
            return Err(StoreError::InvalidInput(
                "client_name must be 1..=128 characters".to_owned(),
            ));
        }
        if redirect_uris.is_empty() || redirect_uris.len() > 8 {
            return Err(StoreError::InvalidInput(
                "redirect_uris must include between 1 and 8 URIs".to_owned(),
            ));
        }
        for uri in redirect_uris {
            if !is_safe_oauth_redirect_uri(uri) {
                return Err(StoreError::InvalidInput(format!(
                    "disallowed redirect_uri '{uri}': must use https:// or loopback http://localhost|127.0.0.1|[::1] without userinfo or fragments"
                )));
            }
        }

        let client_id = format!("vlm_cli_{}", Uuid::new_v4().simple());
        let grant_types = vec!["authorization_code".to_owned(), "refresh_token".to_owned()];
        let uris_json = serde_json::to_string(redirect_uris)?;
        let grants_json = serde_json::to_string(&grant_types)?;
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM oauth_clients", [], |r| r.get(0))?;
        if count >= MAX_OAUTH_CLIENTS {
            // Retire oldest clients that have NO currently active (unrevoked, unexpired) tokens
            // so historical revoked/expired tokens never permanently exhaust DCR capacity.
            let to_evict = count - MAX_OAUTH_CLIENTS + 1;
            let evict_ids: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT c.client_id FROM oauth_clients c
                     WHERE c.created_at < ?3
                       AND NOT EXISTS (SELECT 1 FROM oauth_auth_codes WHERE client_id=c.client_id AND expires_at > ?1)
                       AND NOT EXISTS (SELECT 1 FROM oauth_pending_consent WHERE client_id=c.client_id AND expires_at > ?1)
                       AND NOT EXISTS (
                         SELECT 1 FROM oauth_tokens t
                         WHERE t.client_id = c.client_id
                           AND t.revoked_at IS NULL
                           AND (
                               t.expires_at > ?1
                               OR (t.refresh_expires_at IS NOT NULL AND t.refresh_expires_at > ?1)
                           )
                     )
                     ORDER BY c.created_at ASC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(
                    params![now_str, to_evict, fmt_ts(now - Duration::minutes(15))],
                    |r| r.get(0),
                )?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            for old_cid in &evict_ids {
                tx.execute(
                    "DELETE FROM oauth_tokens WHERE client_id = ?1",
                    params![old_cid],
                )?;
                tx.execute(
                    "DELETE FROM oauth_clients WHERE client_id = ?1",
                    params![old_cid],
                )?;
            }
            let remaining: i64 =
                tx.query_row("SELECT COUNT(*) FROM oauth_clients", [], |r| r.get(0))?;
            if remaining >= MAX_OAUTH_CLIENTS {
                return Err(StoreError::InvalidInput(
                    "maximum OAuth client registrations reached".to_owned(),
                ));
            }
        }

        tx.execute(
            "INSERT INTO oauth_clients (
                client_id, client_name, redirect_uris_json, grant_types_json,
                token_endpoint_auth_method, created_at
             ) VALUES (?1, ?2, ?3, ?4, 'none', ?5)",
            params![client_id, name, uris_json, grants_json, now_str],
        )?;
        tx.commit()?;

        Ok(OAuthClient {
            client_id,
            client_name: name.to_owned(),
            redirect_uris: redirect_uris.to_vec(),
            grant_types,
            token_endpoint_auth_method: "none".to_owned(),
            created_at: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_oauth_pending_consent(
        &self,
        session_key: &str,
        client_id: &str,
        redirect_uri: &str,
        code_challenge: &str,
        state: &str,
        requested_scopes: &[String],
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<String, StoreError> {
        let consent_id = generate_secret_token("vlm_cns_");
        let consent_id_hash = sha256_hex(consent_id.as_bytes());
        let scopes_json = serde_json::to_string(requested_scopes)?;
        let now_str = fmt_ts(now);

        let conn = self.lock()?;
        let _ = conn.execute(
            "DELETE FROM oauth_pending_consent WHERE expires_at <= ?1",
            params![now_str],
        );
        let _ = conn.execute(
            "DELETE FROM oauth_pending_consent
             WHERE consent_id_hash IN (
                 SELECT consent_id_hash FROM oauth_pending_consent
                 ORDER BY created_at DESC
                 LIMIT -1 OFFSET ?1
             )",
            params![MAX_PENDING_CONSENT_ROWS - 1],
        );
        conn.execute(
            "INSERT INTO oauth_pending_consent (
                consent_id_hash, session_key, client_id, redirect_uri,
                code_challenge, state, requested_scopes_json, expires_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                consent_id_hash,
                session_key,
                client_id,
                redirect_uri,
                code_challenge,
                state,
                scopes_json,
                fmt_ts(expires_at),
                now_str,
            ],
        )?;
        Ok(consent_id)
    }

    /// Atomically consumes a single-use OAuth consent transaction bound to `expected_session_key`.
    pub fn consume_oauth_pending_consent(
        &self,
        plaintext_consent_id: &str,
        expected_session_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PendingOAuthConsent>, StoreError> {
        if plaintext_consent_id.is_empty() {
            return Ok(None);
        }
        let candidate_hash = sha256_hex(plaintext_consent_id.as_bytes());
        let now_str = fmt_ts(now);

        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _ = tx.execute(
            "DELETE FROM oauth_pending_consent WHERE expires_at <= ?1",
            params![now_str],
        );

        let rows: Vec<(String, PendingOAuthConsent)> = {
            let mut stmt = tx.prepare(
                "SELECT consent_id_hash, session_key, client_id, redirect_uri,
                        code_challenge, state, requested_scopes_json, expires_at, created_at
                 FROM oauth_pending_consent
                 WHERE expires_at > ?1",
            )?;
            let mapped = stmt.query_map(params![now_str], |r| {
                let scopes_raw: String = r.get(6)?;
                let requested_scopes: Vec<String> =
                    serde_json::from_str(&scopes_raw).unwrap_or_default();
                Ok((
                    r.get::<_, String>(0)?,
                    PendingOAuthConsent {
                        session_key: r.get(1)?,
                        client_id: r.get(2)?,
                        redirect_uri: r.get(3)?,
                        code_challenge: r.get(4)?,
                        state: r.get(5)?,
                        requested_scopes,
                        expires_at: parse_ts_col(r, 7)?,
                        created_at: parse_ts_col(r, 8)?,
                    },
                ))
            })?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let mut matched: Option<(String, PendingOAuthConsent)> = None;
        for (stored_hash, rec) in rows {
            if constant_time_eq_hex(&candidate_hash, &stored_hash) {
                matched = Some((stored_hash, rec));
            }
        }

        if let Some((stored_hash, rec)) = matched {
            if !constant_time_eq_hex(&rec.session_key, expected_session_key) {
                tx.commit()?;
                return Ok(None);
            }
            let deleted = tx.execute(
                "DELETE FROM oauth_pending_consent WHERE consent_id_hash = ?1",
                params![stored_hash],
            )?;
            tx.commit()?;
            if deleted != 1 {
                return Ok(None);
            }
            return Ok(Some(rec));
        }

        tx.commit()?;
        Ok(None)
    }

    pub fn get_oauth_client(&self, client_id: &str) -> Result<Option<OAuthClient>, StoreError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT client_id, client_name, redirect_uris_json, grant_types_json,
                    token_endpoint_auth_method, created_at
             FROM oauth_clients WHERE client_id = ?1",
            params![client_id],
            |row| {
                let uris_raw: String = row.get(2)?;
                let grants_raw: String = row.get(3)?;
                let redirect_uris: Vec<String> =
                    serde_json::from_str(&uris_raw).unwrap_or_default();
                let grant_types: Vec<String> =
                    serde_json::from_str(&grants_raw).unwrap_or_default();
                Ok(OAuthClient {
                    client_id: row.get(0)?,
                    client_name: row.get(1)?,
                    redirect_uris,
                    grant_types,
                    token_endpoint_auth_method: row.get(4)?,
                    created_at: parse_ts_col(row, 5)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_oauth_auth_code(
        &self,
        client_id: &str,
        subject: &str,
        redirect_uri: &str,
        code_challenge: &str,
        scopes: &[String],
        expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<String, StoreError> {
        if scopes.is_empty() {
            return Err(StoreError::InvalidInput(
                "at least one scope must be granted".to_owned(),
            ));
        }
        let plaintext_code = generate_secret_token("vlm_code_");
        let code_hash = sha256_hex(plaintext_code.as_bytes());
        let scopes_json = serde_json::to_string(scopes)?;
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let _ = conn.execute(
            "DELETE FROM oauth_auth_codes WHERE expires_at <= ?1",
            params![now_str],
        );
        conn.execute(
            "INSERT INTO oauth_auth_codes (
                code_hash, client_id, subject, redirect_uri, code_challenge,
                scopes_json, expires_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                code_hash,
                client_id,
                subject,
                redirect_uri,
                code_challenge,
                scopes_json,
                fmt_ts(expires_at),
                now_str,
            ],
        )?;
        Ok(plaintext_code)
    }

    /// Atomically consumes and deletes a single-use OAuth authorization code (`BEGIN IMMEDIATE`).
    pub fn consume_oauth_auth_code(
        &self,
        plaintext_code: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthAuthCode>, StoreError> {
        if plaintext_code.is_empty() {
            return Ok(None);
        }
        let code_hash = sha256_hex(plaintext_code.as_bytes());
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let row: Option<OAuthAuthCode> = tx
            .query_row(
                "SELECT client_id, subject, redirect_uri, code_challenge, scopes_json,
                        expires_at, created_at
                 FROM oauth_auth_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| {
                    let scopes_raw: String = r.get(4)?;
                    let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
                    Ok(OAuthAuthCode {
                        client_id: r.get(0)?,
                        subject: r.get(1)?,
                        redirect_uri: r.get(2)?,
                        code_challenge: r.get(3)?,
                        scopes,
                        expires_at: parse_ts_col(r, 5)?,
                        created_at: parse_ts_col(r, 6)?,
                    })
                },
            )
            .optional()?;

        if let Some(found) = row {
            tx.execute(
                "DELETE FROM oauth_auth_codes WHERE code_hash = ?1",
                params![code_hash],
            )?;
            tx.commit()?;
            if found.expires_at <= now {
                return Ok(None);
            }
            return Ok(Some(found));
        }

        tx.commit()?;
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_oauth_token(
        &self,
        client_id: &str,
        client_name: &str,
        subject: &str,
        scopes: &[String],
        expires_at: DateTime<Utc>,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<CreatedOAuthToken, StoreError> {
        let id = Uuid::new_v4().to_string();
        let family_id = Uuid::new_v4().to_string();
        let access_token = generate_secret_token("vlm_oa_");
        let refresh_token = generate_secret_token("vlm_or_");
        let access_hash = sha256_hex(access_token.as_bytes());
        let refresh_hash = sha256_hex(refresh_token.as_bytes());
        let scopes_json = serde_json::to_string(scopes)?;
        let now_str = fmt_ts(now);

        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO oauth_tokens (
                id, client_id, client_name, subject, access_token_hash, refresh_token_hash,
                scopes_json, expires_at, refresh_expires_at, last_used_at, created_at, revoked_at,
                family_id, rotated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, ?10, NULL, ?11, NULL)",
            params![
                id,
                client_id,
                client_name,
                subject,
                access_hash,
                refresh_hash,
                scopes_json,
                fmt_ts(expires_at),
                fmt_ts(refresh_expires_at),
                now_str,
                family_id,
            ],
        )?;

        Ok(CreatedOAuthToken {
            record: OAuthTokenRecord {
                id,
                client_id: client_id.to_owned(),
                client_name: client_name.to_owned(),
                subject: subject.to_owned(),
                scopes: scopes.to_vec(),
                expires_at,
                refresh_expires_at: Some(refresh_expires_at),
                last_used_at: None,
                created_at: now,
                revoked_at: None,
            },
            access_token,
            refresh_token,
        })
    }

    /// Verifies an OAuth 2.1 access token in constant time (`INV-SEC-01`) and updates `last_used_at`.
    pub fn verify_oauth_access_token(
        &self,
        plaintext_token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthTokenRecord>, StoreError> {
        if plaintext_token.is_empty() {
            return Ok(None);
        }
        let candidate_hash = sha256_hex(plaintext_token.as_bytes());
        let now_str = fmt_ts(now);
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, client_id, client_name, subject, scopes_json, expires_at,
                    refresh_expires_at, last_used_at, created_at, revoked_at, access_token_hash
             FROM oauth_tokens
             WHERE revoked_at IS NULL AND expires_at > ?1",
        )?;
        let rows = stmt.query_map(params![now_str], |row| {
            let scopes_raw: String = row.get(4)?;
            let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
            let rec = OAuthTokenRecord {
                id: row.get(0)?,
                client_id: row.get(1)?,
                client_name: row.get(2)?,
                subject: row.get(3)?,
                scopes,
                expires_at: parse_ts_col(row, 5)?,
                refresh_expires_at: parse_opt_ts_col(row, 6)?,
                last_used_at: parse_opt_ts_col(row, 7)?,
                created_at: parse_ts_col(row, 8)?,
                revoked_at: parse_opt_ts_col(row, 9)?,
            };
            let stored_hash: String = row.get(10)?;
            Ok((rec, stored_hash))
        })?;

        let mut matched: Option<OAuthTokenRecord> = None;
        for row in rows {
            let (rec, stored_hash) = row?;
            if constant_time_eq_hex(&candidate_hash, &stored_hash) && rec.expires_at > now {
                matched = Some(rec);
            }
        }
        drop(stmt);

        if let Some(mut rec) = matched {
            let _ = conn.execute(
                "UPDATE oauth_tokens SET last_used_at = ?1 WHERE id = ?2",
                params![fmt_ts(now), rec.id],
            );
            rec.last_used_at = Some(now);
            return Ok(Some(rec));
        }
        Ok(None)
    }

    /// Atomically rotates an OAuth 2.1 refresh token into a fresh access + refresh token pair,
    /// with OAuth 2.1 §4.3.1 reuse detection (replaying an already-rotated refresh token
    /// immediately revokes the entire token family).
    pub fn rotate_oauth_refresh_token(
        &self,
        plaintext_refresh: &str,
        client_id: &str,
        expires_at: DateTime<Utc>,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<CreatedOAuthToken>, StoreError> {
        if plaintext_refresh.is_empty() {
            return Ok(None);
        }
        let candidate_hash = sha256_hex(plaintext_refresh.as_bytes());
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        struct RefreshCandidate {
            old_id: String,
            client_name: String,
            subject: String,
            scopes: Vec<String>,
            old_ref_exp: Option<DateTime<Utc>>,
            stored_hash: String,
            revoked_at: Option<String>,
            rotated_at: Option<String>,
            family_id: Option<String>,
        }

        let existing: Option<RefreshCandidate> = {
            let mut stmt = tx.prepare(
                "SELECT id, client_name, subject, scopes_json, refresh_expires_at,
                        refresh_token_hash, revoked_at, rotated_at, family_id
                 FROM oauth_tokens
                 WHERE client_id = ?1 AND refresh_token_hash IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![client_id], |row| {
                let scopes_raw: String = row.get(3)?;
                let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
                Ok(RefreshCandidate {
                    old_id: row.get(0)?,
                    client_name: row.get(1)?,
                    subject: row.get(2)?,
                    scopes,
                    old_ref_exp: parse_opt_ts_col(row, 4)?,
                    stored_hash: row.get(5)?,
                    revoked_at: row.get(6)?,
                    rotated_at: row.get(7)?,
                    family_id: row.get(8)?,
                })
            })?;
            let mut found = None;
            for r in rows {
                let item = r?;
                if constant_time_eq_hex(&candidate_hash, &item.stored_hash) {
                    found = Some(item);
                }
            }
            found
        };

        let Some(RefreshCandidate {
            old_id,
            client_name,
            subject,
            scopes,
            old_ref_exp,
            revoked_at,
            rotated_at,
            family_id,
            ..
        }) = existing
        else {
            tx.commit()?;
            return Ok(None);
        };

        let now_str = fmt_ts(now);

        // OAuth 2.1 reuse detection: if an already-rotated or revoked refresh token is replayed,
        // revoke the entire active token family immediately.
        if rotated_at.is_some() || revoked_at.is_some() {
            if let Some(fid) = family_id {
                tx.execute(
                    "UPDATE oauth_tokens SET revoked_at = ?1
                     WHERE family_id = ?2 AND revoked_at IS NULL",
                    params![now_str, fid],
                )?;
            }
            tx.commit()?;
            return Ok(None);
        }

        if old_ref_exp.is_some_and(|exp| exp <= now) {
            tx.commit()?;
            return Ok(None);
        }

        let effective_family = family_id.unwrap_or_else(|| old_id.clone());

        // Mark old token row as rotated & revoked and issue rotated pair in the same family.
        tx.execute(
            "UPDATE oauth_tokens SET revoked_at = ?1, rotated_at = ?1, family_id = ?2 WHERE id = ?3",
            params![now_str, effective_family, old_id],
        )?;

        let new_id = Uuid::new_v4().to_string();
        let access_token = generate_secret_token("vlm_oa_");
        let refresh_token = generate_secret_token("vlm_or_");
        let access_hash = sha256_hex(access_token.as_bytes());
        let refresh_hash = sha256_hex(refresh_token.as_bytes());
        let scopes_json = serde_json::to_string(&scopes)?;

        tx.execute(
            "INSERT INTO oauth_tokens (
                id, client_id, client_name, subject, access_token_hash, refresh_token_hash,
                scopes_json, expires_at, refresh_expires_at, last_used_at, created_at, revoked_at,
                family_id, rotated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, ?10, NULL, ?11, NULL)",
            params![
                new_id,
                client_id,
                client_name,
                subject,
                access_hash,
                refresh_hash,
                scopes_json,
                fmt_ts(expires_at),
                fmt_ts(refresh_expires_at),
                now_str,
                effective_family,
            ],
        )?;
        tx.commit()?;

        Ok(Some(CreatedOAuthToken {
            record: OAuthTokenRecord {
                id: new_id,
                client_id: client_id.to_owned(),
                client_name,
                subject,
                scopes,
                expires_at,
                refresh_expires_at: Some(refresh_expires_at),
                last_used_at: None,
                created_at: now,
                revoked_at: None,
            },
            access_token,
            refresh_token,
        }))
    }

    pub fn list_oauth_tokens(&self) -> Result<Vec<OAuthTokenRecord>, StoreError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, client_id, client_name, subject, scopes_json, expires_at,
                    refresh_expires_at, last_used_at, created_at, revoked_at
             FROM oauth_tokens
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let scopes_raw: String = row.get(4)?;
            let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
            Ok(OAuthTokenRecord {
                id: row.get(0)?,
                client_id: row.get(1)?,
                client_name: row.get(2)?,
                subject: row.get(3)?,
                scopes,
                expires_at: parse_ts_col(row, 5)?,
                refresh_expires_at: parse_opt_ts_col(row, 6)?,
                last_used_at: parse_opt_ts_col(row, 7)?,
                created_at: parse_ts_col(row, 8)?,
                revoked_at: parse_opt_ts_col(row, 9)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Revokes an OAuth 2.1 token and every active token sharing its rotation `family_id`
    /// so clicking Revoke on any row in a rotated chain terminates the whole client grant.
    pub fn revoke_oauth_token(
        &self,
        token_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let now_str = fmt_ts(now);
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let family_id: Option<Option<String>> = tx
            .query_row(
                "SELECT family_id FROM oauth_tokens WHERE id = ?1",
                params![token_id],
                |row| row.get(0),
            )
            .optional()?;
        let changed = match family_id {
            Some(Some(fid)) => tx.execute(
                "UPDATE oauth_tokens SET revoked_at = ?1
                 WHERE (id = ?2 OR family_id = ?3) AND revoked_at IS NULL",
                params![now_str, token_id, fid],
            )?,
            Some(None) => tx.execute(
                "UPDATE oauth_tokens SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
                params![now_str, token_id],
            )?,
            None => 0,
        };
        tx.commit()?;
        Ok(changed > 0)
    }
}

fn prune_screen_revisions_tx(tx: &Connection, screen_id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM screen_revisions
         WHERE screen_id = ?1
           AND revision NOT IN (
               SELECT revision FROM screen_revisions
               WHERE screen_id = ?1
               ORDER BY revision DESC
               LIMIT ?2
           )",
        params![screen_id, MAX_REVISIONS_PER_SCREEN],
    )?;
    Ok(())
}

fn apply_webhook_auto_alert_tx(
    tx: &Connection,
    screen: &Screen,
    payload: &serde_json::Value,
    now_str: &str,
) -> rusqlite::Result<WebhookAlertAction> {
    if !screen.auto_alert {
        return Ok(WebhookAlertAction::None);
    }
    let Some(down_count) = payload
        .get("down_count")
        .and_then(serde_json::Value::as_u64)
    else {
        return Ok(WebhookAlertAction::None);
    };
    let key = format!("webhook:{}", screen.slug);
    if down_count > 0 {
        let pin_id = Uuid::new_v4().to_string();
        let title = format!("{} Alert", screen.title);
        let message = format!("{down_count} service(s) down on {}", screen.slug);
        tx.execute(
            "INSERT INTO alert_pins (
                id, device_id, key, title, message, severity, screen_id,
                expires_at, created_at, cleared_at
             ) VALUES (?1, NULL, ?2, ?3, ?4, 'critical', ?5, NULL, ?6, NULL)
             ON CONFLICT(key) DO UPDATE SET
                device_id = NULL,
                title = excluded.title,
                message = excluded.message,
                severity = excluded.severity,
                screen_id = excluded.screen_id,
                expires_at = NULL,
                created_at = excluded.created_at,
                cleared_at = NULL",
            params![pin_id, key, title, message, screen.id, now_str],
        )?;
        Ok(WebhookAlertAction::Upserted(key))
    } else {
        let cleared = tx.execute(
            "UPDATE alert_pins SET cleared_at = ?1
             WHERE key = ?2 AND cleared_at IS NULL",
            params![now_str, key],
        )?;
        if cleared > 0 {
            Ok(WebhookAlertAction::Cleared(key))
        } else {
            Ok(WebhookAlertAction::None)
        }
    }
}

fn is_safe_oauth_redirect_uri(uri: &str) -> bool {
    // Reject empty, oversized, padded, whitespace, or control-character URIs up front.
    if uri.is_empty()
        || uri.len() > 512
        || uri.trim() != uri
        || uri
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace())
    {
        return false;
    }
    let Ok(parsed) = Url::parse(uri) else {
        return false;
    };
    // OAuth 2.1 §2.3.1 forbids fragments and userinfo in redirect URIs.
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return false;
    }
    let Some(host) = parsed.host() else {
        return false;
    };
    match parsed.scheme() {
        "https" => true,
        "http" => match host {
            Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
            Host::Ipv4(ip) => ip == Ipv4Addr::LOCALHOST,
            Host::Ipv6(ip) => ip == Ipv6Addr::LOCALHOST,
        },
        _ => false,
    }
}

// -----------------------------------------------------------------------------
// Internal Helpers
// -----------------------------------------------------------------------------

pub(crate) fn fmt_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_ts_col(row: &Row<'_>, idx: usize) -> rusqlite::Result<DateTime<Utc>> {
    let raw: String = row.get(idx)?;
    DateTime::parse_from_rfc3339(&raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| rusqlite::Error::InvalidColumnType(idx, raw, rusqlite::types::Type::Text))
}

fn parse_opt_ts_col(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let raw: Option<String> = row.get(idx)?;
    match raw {
        Some(s) => DateTime::parse_from_rfc3339(&s)
            .map(|dt| Some(dt.with_timezone(&Utc)))
            .map_err(|_| rusqlite::Error::InvalidColumnType(idx, s, rusqlite::types::Type::Text)),
        None => Ok(None),
    }
}

fn resolve_timezone(device_tz: Option<&str>, default_tz: &str) -> Tz {
    if let Some(tz_str) = device_tz
        && let Ok(tz) = Tz::from_str(tz_str)
    {
        return tz;
    }
    Tz::from_str(default_tz).unwrap_or(chrono_tz::UTC)
}

fn row_to_device(row: &Row<'_>) -> rusqlite::Result<Device> {
    let bd: u8 = row.get(6)?;
    let bit_depth = BitDepth::from_u8(bd).map_err(|_| {
        rusqlite::Error::InvalidColumnType(
            6,
            "bit_depth".to_owned(),
            rusqlite::types::Type::Integer,
        )
    })?;
    Ok(Device {
        id: row.get(0)?,
        mac: row.get(1)?,
        name: row.get(2)?,
        friendly_id: row.get(3)?,
        width: row.get::<_, i64>(4)? as u32,
        height: row.get::<_, i64>(5)? as u32,
        bit_depth,
        timezone: row.get(7)?,
        default_refresh_secs: row.get::<_, i64>(8)? as u32,
        quiet_start_hour: row.get::<_, Option<i64>>(9)?.map(|v| v as u8),
        quiet_end_hour: row.get::<_, Option<i64>>(10)?.map(|v| v as u8),
        quiet_refresh_secs: row.get::<_, i64>(11)? as u32,
        last_seen_at: parse_opt_ts_col(row, 12)?,
        created_at: parse_ts_col(row, 13)?,
    })
}

fn row_to_screen(row: &Row<'_>) -> rusqlite::Result<Screen> {
    let kind_s: String = row.get(3)?;
    let kind = ScreenKind::parse(&kind_s).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(3, kind_s, rusqlite::types::Type::Text)
    })?;
    let dither_s: String = row.get(8)?;
    let dither = DitherMode::parse(&dither_s).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(8, dither_s, rusqlite::types::Type::Text)
    })?;
    let bd: u8 = row.get(9)?;
    let bit_depth = BitDepth::from_u8(bd).map_err(|_| {
        rusqlite::Error::InvalidColumnType(
            9,
            "bit_depth".to_owned(),
            rusqlite::types::Type::Integer,
        )
    })?;
    let auto_alert_i: i64 = row.get(7)?;
    Ok(Screen {
        id: row.get(0)?,
        slug: row.get(1)?,
        title: row.get(2)?,
        kind,
        preset_name: row.get(4)?,
        definition_json: row.get(5)?,
        data_json: row.get(6)?,
        auto_alert: auto_alert_i != 0,
        dither,
        bit_depth,
        current_revision: row.get(10)?,
        content_hash: row.get(11)?,
        rendered_hash: row.get(12)?,
        rendered_at: parse_opt_ts_col(row, 13)?,
        updated_at: parse_ts_col(row, 14)?,
    })
}

fn row_to_revision(row: &Row<'_>) -> rusqlite::Result<ScreenRevision> {
    let author_s: String = row.get(5)?;
    let author = RevisionAuthor::parse(&author_s).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(5, author_s, rusqlite::types::Type::Text)
    })?;
    let kind_opt: Option<String> = row.get(8)?;
    let kind = kind_opt.as_deref().and_then(ScreenKind::parse);
    let preset_name: Option<String> = row.get(9)?;
    let dither_opt: Option<String> = row.get(10)?;
    let dither = dither_opt.as_deref().and_then(DitherMode::parse);
    let bd_opt: Option<u8> = row.get(11)?;
    let bit_depth = bd_opt.and_then(|v| BitDepth::from_u8(v).ok());
    Ok(ScreenRevision {
        id: row.get(0)?,
        screen_id: row.get(1)?,
        revision: row.get(2)?,
        kind,
        preset_name,
        dither,
        bit_depth,
        definition_json: row.get(3)?,
        data_json: row.get(4)?,
        author,
        note: row.get(6)?,
        created_at: parse_ts_col(row, 7)?,
    })
}

fn row_to_playlist_item(row: &Row<'_>) -> rusqlite::Result<PlaylistItem> {
    let enabled_i: i64 = row.get(4)?;
    Ok(PlaylistItem {
        id: row.get(0)?,
        playlist_id: row.get(1)?,
        screen_id: row.get(2)?,
        position: row.get(3)?,
        enabled: enabled_i != 0,
        start_hour: row.get::<_, Option<i64>>(5)?.map(|v| v as u8),
        end_hour: row.get::<_, Option<i64>>(6)?.map(|v| v as u8),
        days_mask: row.get::<_, i64>(7)? as u8,
    })
}

fn row_to_alert_pin(row: &Row<'_>) -> rusqlite::Result<AlertPin> {
    let sev_s: String = row.get(5)?;
    let severity = AlertSeverity::parse(&sev_s)
        .ok_or_else(|| rusqlite::Error::InvalidColumnType(5, sev_s, rusqlite::types::Type::Text))?;
    Ok(AlertPin {
        id: row.get(0)?,
        device_id: row.get(1)?,
        key: row.get(2)?,
        title: row.get(3)?,
        message: row.get(4)?,
        severity,
        screen_id: row.get(6)?,
        expires_at: parse_opt_ts_col(row, 7)?,
        created_at: parse_ts_col(row, 8)?,
        cleared_at: parse_opt_ts_col(row, 9)?,
    })
}

fn row_to_token(row: &Row<'_>) -> rusqlite::Result<TokenRecord> {
    let scope_s: String = row.get(2)?;
    let scope = TokenScope::parse(&scope_s).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(2, scope_s, rusqlite::types::Type::Text)
    })?;
    Ok(TokenRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        scope,
        screen_slug: row.get(3)?,
        last_used_at: parse_opt_ts_col(row, 4)?,
        created_at: parse_ts_col(row, 5)?,
        revoked_at: parse_opt_ts_col(row, 6)?,
    })
}

fn query_screen_by_slug(conn: &Connection, slug: &str) -> Result<Option<Screen>, StoreError> {
    conn.query_row(
        "SELECT id, slug, title, kind, preset_name, definition_json, data_json,
                auto_alert, dither, bit_depth, current_revision, content_hash,
                rendered_hash, rendered_at, updated_at
         FROM screens
         WHERE slug = ?1",
        params![slug],
        row_to_screen,
    )
    .optional()
    .map_err(StoreError::from)
}

fn query_screen_by_id(conn: &Connection, id: &str) -> Result<Option<Screen>, StoreError> {
    conn.query_row(
        "SELECT id, slug, title, kind, preset_name, definition_json, data_json,
                auto_alert, dither, bit_depth, current_revision, content_hash,
                rendered_hash, rendered_at, updated_at
         FROM screens
         WHERE id = ?1",
        params![id],
        row_to_screen,
    )
    .optional()
    .map_err(StoreError::from)
}

fn query_playlist_with_items(
    conn: &Connection,
    device_id: &str,
) -> Result<PlaylistWithItems, StoreError> {
    struct PlaylistHeaderRow {
        id: String,
        name: String,
        cursor_index: i64,
        updated_at: DateTime<Utc>,
        default_refresh_secs: u32,
        quiet_start_hour: Option<u8>,
        quiet_end_hour: Option<u8>,
        quiet_refresh_secs: u32,
    }

    let header = conn
        .query_row(
            "SELECT p.id, p.name, p.cursor_index, p.updated_at,
                    d.default_refresh_secs, d.quiet_start_hour, d.quiet_end_hour, d.quiet_refresh_secs
             FROM playlists p
             JOIN devices d ON d.id = p.device_id
             WHERE p.device_id = ?1",
            params![device_id],
            |row| {
                Ok(PlaylistHeaderRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    cursor_index: row.get(2)?,
                    updated_at: parse_ts_col(row, 3)?,
                    default_refresh_secs: row.get::<_, i64>(4)? as u32,
                    quiet_start_hour: row.get::<_, Option<i64>>(5)?.map(|v| v as u8),
                    quiet_end_hour: row.get::<_, Option<i64>>(6)?.map(|v| v as u8),
                    quiet_refresh_secs: row.get::<_, i64>(7)? as u32,
                })
            },
        )
        .optional()?
        .ok_or_else(|| {
            StoreError::NotFound(format!("playlist for device '{device_id}' not found"))
        })?;

    let mut stmt = conn.prepare(
        "SELECT id, playlist_id, screen_id, position, enabled, start_hour, end_hour, days_mask
         FROM playlist_items
         WHERE playlist_id = ?1
         ORDER BY position ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![header.id], row_to_playlist_item)?;
    let items = rows.collect::<Result<Vec<_>, _>>()?;

    Ok(PlaylistWithItems {
        id: header.id,
        device_id: device_id.to_owned(),
        name: header.name,
        cursor_index: usize::try_from(header.cursor_index).unwrap_or(0),
        updated_at: header.updated_at,
        default_refresh_secs: header.default_refresh_secs,
        quiet_start_hour: header.quiet_start_hour,
        quiet_end_hour: header.quiet_end_hour,
        quiet_refresh_secs: header.quiet_refresh_secs,
        items,
    })
}
