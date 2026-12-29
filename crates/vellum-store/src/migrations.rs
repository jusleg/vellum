use chrono::Utc;
use rusqlite::{Connection, TransactionBehavior, params};

use crate::error::StoreError;

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "0001_initial_schema",
        sql: r#"
        CREATE TABLE devices (
            id TEXT PRIMARY KEY,
            mac TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL,
            friendly_id TEXT NOT NULL UNIQUE,
            api_key_hash TEXT NOT NULL UNIQUE,
            width INTEGER NOT NULL DEFAULT 800,
            height INTEGER NOT NULL DEFAULT 480,
            bit_depth INTEGER NOT NULL DEFAULT 1 CHECK (bit_depth IN (1, 2)),
            timezone TEXT,
            default_refresh_secs INTEGER NOT NULL DEFAULT 900,
            quiet_start_hour INTEGER,
            quiet_end_hour INTEGER,
            quiet_refresh_secs INTEGER NOT NULL DEFAULT 3600,
            last_seen_at TEXT,
            created_at TEXT NOT NULL,
            CHECK (
                (quiet_start_hour IS NULL AND quiet_end_hour IS NULL)
                OR (
                    quiet_start_hour IS NOT NULL
                    AND quiet_end_hour IS NOT NULL
                    AND quiet_start_hour >= 0 AND quiet_start_hour < 24
                    AND quiet_end_hour >= 0 AND quiet_end_hour < 24
                )
            )
        );

        CREATE TABLE screens (
            id TEXT PRIMARY KEY,
            slug TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('dsl', 'svg', 'image', 'preset')),
            preset_name TEXT,
            definition_json TEXT NOT NULL,
            data_json TEXT NOT NULL,
            auto_alert INTEGER NOT NULL DEFAULT 0 CHECK (auto_alert IN (0, 1)),
            dither TEXT NOT NULL DEFAULT 'atkinson' CHECK (dither IN ('atkinson', 'floyd_steinberg', 'ordered', 'threshold')),
            bit_depth INTEGER NOT NULL DEFAULT 1 CHECK (bit_depth IN (1, 2)),
            current_revision INTEGER NOT NULL DEFAULT 0,
            content_hash TEXT NOT NULL,
            rendered_hash TEXT,
            rendered_at TEXT,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE device_telemetry (
            id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            battery_voltage REAL,
            rssi INTEGER,
            fw_version TEXT,
            screen_id TEXT REFERENCES screens(id) ON DELETE SET NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE INDEX idx_device_telemetry_device_time
            ON device_telemetry (device_id, recorded_at DESC);

        CREATE TABLE device_logs (
            id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            payload_json TEXT NOT NULL,
            recorded_at TEXT NOT NULL
        );
        CREATE INDEX idx_device_logs_device_time
            ON device_logs (device_id, recorded_at DESC);

        CREATE TABLE screen_renders (
            id TEXT PRIMARY KEY,
            screen_id TEXT NOT NULL REFERENCES screens(id) ON DELETE CASCADE,
            content_hash TEXT NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            bit_depth INTEGER NOT NULL CHECK (bit_depth IN (1, 2)),
            png_hash TEXT NOT NULL,
            rendered_at TEXT NOT NULL,
            UNIQUE (screen_id, content_hash, width, height, bit_depth)
        );

        CREATE TABLE screen_revisions (
            id TEXT PRIMARY KEY,
            screen_id TEXT NOT NULL REFERENCES screens(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL CHECK (revision > 0),
            definition_json TEXT NOT NULL,
            data_json TEXT NOT NULL,
            author TEXT NOT NULL CHECK (author IN ('ui', 'mcp', 'system')),
            note TEXT,
            created_at TEXT NOT NULL,
            UNIQUE (screen_id, revision)
        );
        CREATE INDEX idx_screen_revisions_screen_rev
            ON screen_revisions (screen_id, revision DESC);

        CREATE TABLE playlists (
            id TEXT PRIMARY KEY,
            device_id TEXT NOT NULL UNIQUE REFERENCES devices(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            cursor_index INTEGER NOT NULL DEFAULT 0 CHECK (cursor_index >= 0),
            updated_at TEXT NOT NULL
        );

        CREATE TABLE playlist_items (
            id TEXT PRIMARY KEY,
            playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
            screen_id TEXT NOT NULL REFERENCES screens(id) ON DELETE CASCADE,
            position INTEGER NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
            start_hour INTEGER,
            end_hour INTEGER,
            days_mask INTEGER NOT NULL DEFAULT 127 CHECK (days_mask >= 0 AND days_mask <= 127),
            CHECK (
                (start_hour IS NULL AND end_hour IS NULL)
                OR (
                    start_hour IS NOT NULL
                    AND end_hour IS NOT NULL
                    AND start_hour >= 0 AND start_hour < 24
                    AND end_hour >= 0 AND end_hour < 24
                )
            )
        );
        CREATE INDEX idx_playlist_items_order
            ON playlist_items (playlist_id, position ASC, id ASC);

        CREATE TABLE alert_pins (
            id TEXT PRIMARY KEY,
            device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
            key TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL,
            message TEXT NOT NULL,
            severity TEXT NOT NULL CHECK (severity IN ('warn', 'critical')),
            screen_id TEXT REFERENCES screens(id) ON DELETE SET NULL,
            expires_at TEXT,
            created_at TEXT NOT NULL,
            cleared_at TEXT
        );
        CREATE INDEX idx_alert_pins_active
            ON alert_pins (cleared_at, expires_at);

        CREATE TABLE tokens (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            scope TEXT NOT NULL CHECK (scope IN ('mcp', 'webhook', 'admin')),
            screen_slug TEXT,
            token_hash TEXT NOT NULL UNIQUE,
            last_used_at TEXT,
            created_at TEXT NOT NULL,
            revoked_at TEXT,
            CHECK (
                (scope = 'webhook' AND screen_slug IS NOT NULL)
                OR (scope != 'webhook' AND screen_slug IS NULL)
            )
        );
        CREATE INDEX idx_tokens_scope_active
            ON tokens (scope, revoked_at);

        CREATE TABLE oidc_pending_auth (
            state_hash TEXT PRIMARY KEY,
            nonce TEXT NOT NULL,
            pkce_verifier TEXT NOT NULL,
            redirect_to TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX idx_oidc_pending_auth_expires
            ON oidc_pending_auth (expires_at);

        CREATE TABLE oidc_sessions (
            id TEXT PRIMARY KEY,
            token_hash TEXT NOT NULL UNIQUE,
            subject TEXT NOT NULL,
            email TEXT,
            name TEXT,
            groups_json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX idx_oidc_sessions_expires
            ON oidc_sessions (expires_at);
    "#,
    },
    Migration {
        version: 2,
        name: "0002_mcp_oauth",
        sql: r#"
        CREATE TABLE oauth_clients (
            client_id TEXT PRIMARY KEY,
            client_name TEXT NOT NULL,
            redirect_uris_json TEXT NOT NULL,
            grant_types_json TEXT NOT NULL,
            token_endpoint_auth_method TEXT NOT NULL DEFAULT 'none',
            created_at TEXT NOT NULL
        );

        CREATE TABLE oauth_auth_codes (
            code_hash TEXT PRIMARY KEY,
            client_id TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
            subject TEXT NOT NULL,
            redirect_uri TEXT NOT NULL,
            code_challenge TEXT NOT NULL,
            scopes_json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX idx_oauth_auth_codes_expires
            ON oauth_auth_codes (expires_at);

        CREATE TABLE oauth_tokens (
            id TEXT PRIMARY KEY,
            client_id TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
            client_name TEXT NOT NULL,
            subject TEXT NOT NULL,
            access_token_hash TEXT NOT NULL UNIQUE,
            refresh_token_hash TEXT UNIQUE,
            scopes_json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            refresh_expires_at TEXT,
            last_used_at TEXT,
            created_at TEXT NOT NULL,
            revoked_at TEXT
        );
        CREATE INDEX idx_oauth_tokens_active
            ON oauth_tokens (revoked_at, expires_at);
    "#,
    },
    Migration {
        version: 3,
        name: "0003_revision_metadata",
        sql: r#"
        ALTER TABLE screen_revisions ADD COLUMN kind TEXT;
        ALTER TABLE screen_revisions ADD COLUMN preset_name TEXT;
        ALTER TABLE screen_revisions ADD COLUMN dither TEXT;
        ALTER TABLE screen_revisions ADD COLUMN bit_depth INTEGER;
    "#,
    },
    Migration {
        version: 4,
        name: "0004_security_hardening",
        sql: r#"
        ALTER TABLE oauth_tokens ADD COLUMN family_id TEXT;
        ALTER TABLE oauth_tokens ADD COLUMN rotated_at TEXT;
        CREATE INDEX idx_oauth_tokens_family ON oauth_tokens (family_id);

        CREATE TABLE oauth_pending_consent (
            consent_id_hash TEXT PRIMARY KEY,
            session_key TEXT NOT NULL,
            client_id TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
            redirect_uri TEXT NOT NULL,
            code_challenge TEXT NOT NULL,
            state TEXT NOT NULL,
            requested_scopes_json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX idx_oauth_pending_consent_expires
            ON oauth_pending_consent (expires_at);
    "#,
    },
    Migration {
        version: 5,
        name: "0005_named_sources",
        sql: r#"
        CREATE TABLE sources (
            name TEXT PRIMARY KEY,
            data_json TEXT,
            updated_at TEXT,
            stale_after_secs INTEGER CHECK(stale_after_secs > 0)
        );
        CREATE TABLE screen_sources (
            screen_id TEXT NOT NULL REFERENCES screens(id) ON DELETE CASCADE,
            name TEXT NOT NULL REFERENCES sources(name) ON DELETE RESTRICT,
            PRIMARY KEY (screen_id,name)
        );
        CREATE INDEX idx_screen_sources_name ON screen_sources(name);

        -- Extend the token scope constraint while retaining all prior token hashes.
        ALTER TABLE tokens RENAME TO old_tokens;
        DROP INDEX idx_tokens_scope_active;
        CREATE TABLE tokens (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            scope TEXT NOT NULL CHECK (scope IN ('mcp', 'webhook', 'source', 'admin')),
            screen_slug TEXT,
            token_hash TEXT NOT NULL UNIQUE,
            last_used_at TEXT,
            created_at TEXT NOT NULL,
            revoked_at TEXT,
            CHECK (
                (scope IN ('webhook','source') AND screen_slug IS NOT NULL)
                OR (scope NOT IN ('webhook','source') AND screen_slug IS NULL)
            )
        );
        CREATE INDEX idx_tokens_scope_active
            ON tokens (scope, revoked_at);
        INSERT INTO tokens SELECT * FROM old_tokens;
        DROP TABLE old_tokens;
        "#,
    },
    Migration {
        version: 6,
        name: "0006_source_polling",
        sql: r#"
        ALTER TABLE sources ADD COLUMN poll_url TEXT;
        ALTER TABLE sources ADD COLUMN poll_interval_secs INTEGER;
        ALTER TABLE sources ADD COLUMN poll_headers_json TEXT;
        ALTER TABLE sources ADD COLUMN last_polled_at TEXT;
        ALTER TABLE sources ADD COLUMN last_poll_error TEXT;
        ALTER TABLE sources ADD COLUMN next_poll_at TEXT;
        CREATE INDEX idx_sources_next_poll ON sources (next_poll_at) WHERE poll_url IS NOT NULL;
        "#,
    },
];

pub const CURRENT_SCHEMA_VERSION: i64 = 6;

pub fn run_migrations(conn: &mut Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );",
    )?;

    for migration in MIGRATIONS {
        let already_applied: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
                params![migration.version],
                |row| row.get(0),
            )
            .map_err(|e| StoreError::Migration(e.to_string()))?;

        if already_applied {
            continue;
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let recheck: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
            params![migration.version],
            |row| row.get(0),
        )?;
        if recheck {
            tx.commit()?;
            continue;
        }

        tx.execute_batch(migration.sql)
            .map_err(|e| StoreError::Migration(format!("{}: {e}", migration.name)))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![
                migration.version,
                migration.name,
                Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            ],
        )?;
        tx.commit()?;
    }

    Ok(())
}

#[test]
fn model_upgrade_from_v4_preserves_existing_token_scopes() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT,applied_at TEXT);").unwrap();
    for m in &MIGRATIONS[..4] {
        conn.execute_batch(m.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1,?2,'')",
            params![m.version, m.name],
        )
        .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO tokens VALUES ('id','old','webhook','desk','hash',NULL,'created',NULL)",
    )
    .unwrap();
    run_migrations(&mut conn).unwrap();
    run_migrations(&mut conn).unwrap();
    assert!(conn.query_row("SELECT EXISTS(SELECT 1 FROM tokens WHERE scope='webhook' AND screen_slug='desk' AND token_hash='hash' AND revoked_at IS NULL)",[],|r|r.get::<_,bool>(0)).unwrap());
}
