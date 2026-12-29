use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

use chrono::{DateTime, Duration, TimeZone, Utc};
use proptest::prelude::*;
use serde::Deserialize;
use vellum_core::protocol::DisplayResponse;
use vellum_core::scheduler::{
    BatteryPinAction, ScheduleInput, ScheduleSelection, SchedulerState, TimeWindow,
    evaluate_schedule,
};
use vellum_core::types::{
    AlertPin, AlertSeverity, BitDepth, DitherMode, PlaylistItem, RevisionAuthor, ScreenKind,
    TokenScope,
};
use vellum_core::{ALERT_MAX_REFRESH_SECS, DAYS_MASK_ALL, DEFAULT_CRITICAL_BATTERY_VOLTS};

use crate::{
    RegisterDeviceInput, SetPlaylistInput, SetPlaylistItemInput, Store, StoreError, TelemetryInput,
    UpsertAlertPinInput, UpsertScreenInput, WebhookAlertAction, constant_time_eq_hex, sha256_hex,
};

fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap()
}

fn sample_screen_input(slug: &str, def: &str, data: &str, auto_alert: bool) -> UpsertScreenInput {
    UpsertScreenInput {
        slug: slug.to_owned(),
        title: format!("Title {slug}"),
        kind: ScreenKind::Dsl,
        preset_name: None,
        definition_json: def.to_owned(),
        data_json: data.to_owned(),
        auto_alert,
        dither: DitherMode::Threshold,
        bit_depth: BitDepth::One,
        author: RevisionAuthor::Mcp,
        note: Some("test upsert".to_owned()),
    }
}

#[test]
fn model_migrations_create_all_12_tables_and_reopen_idempotently() {
    let db_path = std::env::temp_dir().join(format!("vellum-mig-{}.db", uuid::Uuid::new_v4()));
    {
        let _store = Store::open(&db_path).unwrap();
    }
    // Re-opening must be idempotent.
    let _store2 = Store::open(&db_path).unwrap();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name ASC")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    for expected in [
        "alert_pins",
        "device_logs",
        "device_telemetry",
        "devices",
        "oauth_auth_codes",
        "oauth_clients",
        "oauth_tokens",
        "oidc_pending_auth",
        "oidc_sessions",
        "playlist_items",
        "playlists",
        "schema_migrations",
        "screen_renders",
        "screen_revisions",
        "screens",
        "tokens",
    ] {
        assert!(
            tables.contains(&expected.to_owned()),
            "missing table {expected}; found {tables:?}"
        );
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

#[test]
fn model_inv_sec_01_and_03_tokens_device_auth_and_oidc_lifecycle() {
    let db_path = std::env::temp_dir().join(format!("vellum-auth-{}.db", uuid::Uuid::new_v4()));
    let store = Store::open(&db_path).unwrap();
    let now = base_time();

    // Device registration & auth (INV-SEC-01)
    let reg = store
        .register_device(RegisterDeviceInput::new("aa:bb:cc:dd:ee:01", "Desk"), now)
        .unwrap();
    assert_eq!(reg.device.mac, "AA:BB:CC:DD:EE:01");

    // Valid token + omitted MAC or matching MAC (case-insensitive)
    assert_eq!(
        store.authenticate_device(&reg.api_key, None).unwrap().id,
        reg.device.id
    );
    assert_eq!(
        store
            .authenticate_device(&reg.api_key, Some("aa:bb:cc:dd:ee:01"))
            .unwrap()
            .id,
        reg.device.id
    );
    // Wrong MAC must fail with Unauthorized
    assert!(matches!(
        store.authenticate_device(&reg.api_key, Some("11:22:33:44:55:66")),
        Err(StoreError::Unauthorized(_))
    ));
    // Wrong token must fail
    assert!(matches!(
        store.authenticate_device("vlm_dev_wrong", None),
        Err(StoreError::Unauthorized(_))
    ));

    // Scoped tokens: MCP, Webhook, Admin
    let mcp = store
        .create_token("home-agent", TokenScope::Mcp, None, now)
        .unwrap();
    let wh = store
        .create_token("kuma-hook", TokenScope::Webhook, Some("homelab"), now)
        .unwrap();
    let admin = store
        .create_token("admin-cli", TokenScope::Admin, None, now)
        .unwrap();

    // Webhook without slug rejected
    assert!(
        store
            .create_token("bad-wh", TokenScope::Webhook, None, now)
            .is_err()
    );
    // MCP with slug rejected
    assert!(
        store
            .create_token("bad-mcp", TokenScope::Mcp, Some("homelab"), now)
            .is_err()
    );

    assert_eq!(
        store
            .verify_token(&mcp.plaintext_token, TokenScope::Mcp, None, now)
            .unwrap()
            .id,
        mcp.record.id
    );
    // Cross-scope rejection
    assert!(matches!(
        store.verify_token(&mcp.plaintext_token, TokenScope::Admin, None, now),
        Err(StoreError::Unauthorized(_))
    ));
    // Webhook slug enforcement
    assert_eq!(
        store
            .verify_token(
                &wh.plaintext_token,
                TokenScope::Webhook,
                Some("homelab"),
                now
            )
            .unwrap()
            .id,
        wh.record.id
    );
    assert!(matches!(
        store.verify_token(
            &wh.plaintext_token,
            TokenScope::Webhook,
            Some("other-slug"),
            now
        ),
        Err(StoreError::Unauthorized(_))
    ));

    // Revocation immediately blocks verification
    assert!(store.revoke_token(&admin.record.id, now).unwrap());
    assert!(matches!(
        store.verify_token(&admin.plaintext_token, TokenScope::Admin, None, now),
        Err(StoreError::Unauthorized(_))
    ));

    // OIDC pending auth single-use (INV-SEC-03)
    let state_plain = "oidc_state_secret_value_12345";
    store
        .insert_pending_auth(
            state_plain,
            "nonce-1",
            "verifier-1",
            "/dashboard",
            now + Duration::minutes(10),
            now,
        )
        .unwrap();
    let first = store
        .consume_pending_auth(state_plain, now + Duration::minutes(1))
        .unwrap();
    assert!(first.is_some());
    assert_eq!(first.unwrap().nonce, "nonce-1");
    // Second consume must return None (single-use)
    let second = store
        .consume_pending_auth(state_plain, now + Duration::minutes(1))
        .unwrap();
    assert!(second.is_none());

    // Expired pending auth returns None
    store
        .insert_pending_auth(
            "expired_state",
            "nonce-2",
            "verifier-2",
            "/",
            now + Duration::minutes(5),
            now,
        )
        .unwrap();
    assert!(
        store
            .consume_pending_auth("expired_state", now + Duration::minutes(5))
            .unwrap()
            .is_none()
    );

    // OIDC sessions (INV-SEC-01, INV-SEC-03)
    let sess = store
        .create_session(
            "sub-42",
            Some("admin@example.com"),
            Some("Admin"),
            &["admins".to_owned()],
            now + Duration::hours(12),
            now,
        )
        .unwrap();
    let loaded = store
        .get_valid_session(&sess.plaintext_token, now + Duration::hours(1))
        .unwrap()
        .unwrap();
    assert_eq!(loaded.subject, "sub-42");
    assert_eq!(loaded.groups, vec!["admins".to_owned()]);
    assert!(
        store
            .get_valid_session(&sess.plaintext_token, now + Duration::hours(13))
            .unwrap()
            .is_none()
    );
    assert!(store.delete_session(&sess.plaintext_token).unwrap());
    assert!(
        store
            .get_valid_session(&sess.plaintext_token, now + Duration::hours(1))
            .unwrap()
            .is_none()
    );

    // Verify zero plaintext tokens exist in the SQLite tables (INV-SEC-01).
    let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
    let stored_dev_hash: String = raw_conn
        .query_row("SELECT api_key_hash FROM devices LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_ne!(stored_dev_hash, reg.api_key);
    assert!(constant_time_eq_hex(
        &stored_dev_hash,
        &sha256_hex(reg.api_key.as_bytes())
    ));

    let stored_tok_hashes: Vec<String> = raw_conn
        .prepare("SELECT token_hash FROM tokens")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for h in &stored_tok_hashes {
        assert_ne!(h, &mcp.plaintext_token);
        assert_ne!(h, &wh.plaintext_token);
        assert_ne!(h, &admin.plaintext_token);
    }

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

#[test]
fn model_inv_sched_05_concurrent_wakes_serialize_atomically() {
    let db_path = std::env::temp_dir().join(format!("vellum-conc-{}.db", uuid::Uuid::new_v4()));
    let setup_store = Store::open(&db_path).unwrap();
    let now = base_time();

    let reg = setup_store
        .register_device(RegisterDeviceInput::new("AA:BB:CC:DD:EE:99", "Wall"), now)
        .unwrap();

    let mut screen_ids = Vec::new();
    for i in 0..4 {
        let s = setup_store
            .upsert_screen(
                sample_screen_input(&format!("screen-{i}"), "{}", "{}", false),
                now,
            )
            .unwrap();
        screen_ids.push(s.id);
    }

    setup_store
        .set_playlist(
            &reg.device.id,
            SetPlaylistInput {
                items: screen_ids
                    .iter()
                    .map(|sid| SetPlaylistItemInput {
                        screen_id: sid.clone(),
                        enabled: true,
                        start_hour: None,
                        end_hour: None,
                        days_mask: DAYS_MASK_ALL,
                    })
                    .collect(),
                quiet_window: None,
                quiet_refresh_secs: None,
                default_refresh_secs: None,
            },
            now,
        )
        .unwrap();
    drop(setup_store);

    // Open two independent SQLite connections to the same file and race 12 wakes each (24 total).
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for t in 0..2 {
        let path = db_path.clone();
        let dev_id = reg.device.id.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let store = Store::open(&path).unwrap();
            barrier.wait();
            let mut served = Vec::new();
            for i in 0..12 {
                let ts = now + Duration::seconds((t * 100 + i) as i64);
                let wake = store.evaluate_and_advance_wake(&dev_id, ts, "UTC").unwrap();
                match wake.decision.selection {
                    ScheduleSelection::Screen { screen_id, .. } => served.push(screen_id),
                    other => panic!("expected Screen selection, got {other:?}"),
                }
            }
            served
        }));
    }

    let mut all_served = Vec::new();
    for h in handles {
        all_served.extend(h.join().unwrap());
    }

    assert_eq!(all_served.len(), 24);
    for sid in &screen_ids {
        let count = all_served.iter().filter(|s| *s == sid).count();
        assert_eq!(
            count, 6,
            "expected every screen served exactly 6 times across 24 serialized wakes; got {count}"
        );
    }

    let verify_store = Store::open(&db_path).unwrap();
    let pl = verify_store.get_playlist(&reg.device.id).unwrap();
    assert_eq!(pl.cursor_index, 0); // 24 % 4 == 0

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

#[test]
fn model_revisions_rollback_delete_guard_and_webhook_invariants() {
    let store = Store::open_in_memory().unwrap();
    let now = base_time();

    let reg = store
        .register_device(RegisterDeviceInput::new("AA:BB:CC:DD:EE:02", "Office"), now)
        .unwrap();

    // Create screen (rev 1) -> update (rev 2) -> push_screen_data (rev 3) -> rollback to 1 (rev 4)
    let s1 = store
        .upsert_screen(
            sample_screen_input("homelab", r#"{"v":1}"#, r#"{"down_count":0}"#, true),
            now,
        )
        .unwrap();
    assert_eq!(s1.current_revision, 1);

    let s2 = store
        .upsert_screen(
            sample_screen_input("homelab", r#"{"v":2}"#, r#"{"down_count":0}"#, true),
            now + Duration::minutes(1),
        )
        .unwrap();
    assert_eq!(s2.current_revision, 2);

    let s3 = store
        .push_screen_data(
            "homelab",
            r#"{"down_count":0,"note":"mcp"}"#,
            RevisionAuthor::Mcp,
            Some("manual push".to_owned()),
            now + Duration::minutes(2),
        )
        .unwrap();
    assert_eq!(s3.current_revision, 3);

    let s4 = store
        .rollback_screen(
            "homelab",
            1,
            RevisionAuthor::Ui,
            None,
            now + Duration::minutes(3),
        )
        .unwrap();
    assert_eq!(s4.current_revision, 4);
    assert_eq!(s4.definition_json, r#"{"v":1}"#);
    assert_eq!(s4.data_json, r#"{"down_count":0}"#);

    let revs = store.list_revisions(&s1.id, 10).unwrap();
    assert_eq!(
        revs.iter().map(|r| r.revision).collect::<Vec<_>>(),
        vec![4, 3, 2, 1]
    );

    // Put screen as sole enabled playlist item -> delete(force=false) rejected (INV-REV-02)
    store
        .set_playlist(
            &reg.device.id,
            SetPlaylistInput {
                items: vec![SetPlaylistItemInput {
                    screen_id: s1.id.clone(),
                    enabled: true,
                    start_hour: None,
                    end_hour: None,
                    days_mask: DAYS_MASK_ALL,
                }],
                ..Default::default()
            },
            now,
        )
        .unwrap();

    assert!(matches!(
        store.delete_screen("homelab", false),
        Err(StoreError::Conflict(_))
    ));

    // Single-null playlist item window rejected (INV-SCHED-04)
    assert!(
        store
            .set_playlist(
                &reg.device.id,
                SetPlaylistInput {
                    items: vec![SetPlaylistItemInput {
                        screen_id: s1.id.clone(),
                        enabled: true,
                        start_hour: Some(9),
                        end_hour: None,
                        days_mask: DAYS_MASK_ALL,
                    }],
                    ..Default::default()
                },
                now,
            )
            .is_err()
    );

    // Manual & battery alerts exist alongside webhook auto-alert (INV-WH-01)
    store
        .upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: "manual:maint".to_owned(),
                title: "Maintenance".to_owned(),
                message: "Planned work".to_owned(),
                severity: AlertSeverity::Warn,
                screen_id: None,
                expires_at: None,
            },
            now,
        )
        .unwrap();
    store
        .record_telemetry_and_maintain_battery_pin(
            TelemetryInput {
                device_id: reg.device.id.clone(),
                battery_voltage: Some(3.20),
                rssi: Some(-55),
                fw_version: Some("1.8.22".to_owned()),
                screen_id: Some(s1.id.clone()),
            },
            DEFAULT_CRITICAL_BATTERY_VOLTS,
            now,
        )
        .unwrap();

    // Manual alerts cannot overwrite reserved webhook:* or battery:* namespaces (INV-WH-01)
    assert!(matches!(
        store.upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: "webhook:homelab".to_owned(),
                title: "Spoof".to_owned(),
                message: "Should fail".to_owned(),
                severity: AlertSeverity::Critical,
                screen_id: None,
                expires_at: None,
            },
            now,
        ),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: "battery:dev-1".to_owned(),
                title: "Spoof".to_owned(),
                message: "Should fail".to_owned(),
                severity: AlertSeverity::Critical,
                screen_id: None,
                expires_at: None,
            },
            now,
        ),
        Err(StoreError::InvalidInput(_))
    ));

    // Webhook down_count=2 updates data_json in place (NO new revision!) and upserts webhook:homelab
    let down_json = r#"{"down_count":2}"#;
    let wh_down = store
        .apply_webhook_push("homelab", down_json, now + Duration::minutes(4))
        .unwrap();
    assert_eq!(wh_down.screen.current_revision, 4); // INV-REV-01: unchanged
    assert_eq!(
        wh_down.auto_alert_action,
        WebhookAlertAction::Upserted("webhook:homelab".to_owned())
    );
    assert_eq!(store.list_revisions(&s1.id, 10).unwrap().len(), 4);

    // Webhook down_count=0 clears ONLY webhook:homelab (INV-WH-01)
    let ok_json = r#"{"down_count":0}"#;
    let wh_ok = store
        .apply_webhook_push("homelab", ok_json, now + Duration::minutes(5))
        .unwrap();
    let ok_hash = wh_ok.screen.content_hash.clone();
    assert_eq!(wh_ok.screen.current_revision, 4);
    assert_eq!(
        wh_ok.auto_alert_action,
        WebhookAlertAction::Cleared("webhook:homelab".to_owned())
    );

    let active_keys: Vec<String> = store
        .list_active_alerts(Some(&reg.device.id), now + Duration::minutes(6))
        .unwrap()
        .into_iter()
        .map(|a| a.key)
        .collect();
    assert!(!active_keys.contains(&"webhook:homelab".to_owned()));
    assert!(active_keys.contains(&"manual:maint".to_owned()));
    assert!(active_keys.contains(&format!("battery:{}", reg.device.id)));

    // Multi-res render cache & default rendered hash
    let r1 = store
        .put_cached_render(
            &s1.id,
            &ok_hash,
            800,
            480,
            BitDepth::One,
            "aaaaaaaaaaaaaaaa",
            now,
        )
        .unwrap();
    let r2 = store
        .put_cached_render(
            &s1.id,
            &ok_hash,
            1872,
            1404,
            BitDepth::Two,
            "bbbbbbbbbbbbbbbb",
            now,
        )
        .unwrap();
    assert_ne!(r1.png_hash, r2.png_hash);
    assert_eq!(
        store
            .get_cached_render(&s1.id, &ok_hash, 800, 480, BitDepth::One)
            .unwrap()
            .unwrap()
            .png_hash,
        "aaaaaaaaaaaaaaaa"
    );
    assert_eq!(
        store
            .get_cached_render(&s1.id, &ok_hash, 1872, 1404, BitDepth::Two)
            .unwrap()
            .unwrap()
            .png_hash,
        "bbbbbbbbbbbbbbbb"
    );
    store
        .update_default_rendered_hash(&s1.id, "aaaaaaaaaaaaaaaa", now)
        .unwrap();
    assert_eq!(
        store
            .get_screen_by_id(&s1.id)
            .unwrap()
            .unwrap()
            .rendered_hash
            .as_deref(),
        Some("aaaaaaaaaaaaaaaa")
    );

    // Re-trigger webhook:homelab alert and create scoped webhook token, then delete screen:
    // deletion must atomically clear webhook:homelab alert AND revoke scoped webhook tokens.
    let wh_tok = store
        .create_token("homelab-wh", TokenScope::Webhook, Some("homelab"), now)
        .unwrap();
    store
        .apply_webhook_push("homelab", down_json, now + Duration::minutes(7))
        .unwrap();
    assert!(
        store
            .list_active_alerts(None, now + Duration::minutes(8))
            .unwrap()
            .iter()
            .any(|a| a.key == "webhook:homelab")
    );

    // Verify rollback restores kind/preset/dither/bit_depth metadata across kind changes
    let mut svg_in = sample_screen_input("kind-test", r#"{"v":1}"#, r#"{}"#, false);
    svg_in.kind = ScreenKind::Dsl;
    svg_in.dither = DitherMode::Threshold;
    svg_in.bit_depth = BitDepth::One;
    let kt1 = store.upsert_screen(svg_in, now).unwrap();
    assert_eq!(kt1.kind, ScreenKind::Dsl);

    let mut kt2_in = sample_screen_input(
        "kind-test",
        r#"{"svg":"<svg viewBox='0 0 10 10'/>"}"#,
        r#"{}"#,
        false,
    );
    kt2_in.kind = ScreenKind::Svg;
    kt2_in.dither = DitherMode::Atkinson;
    kt2_in.bit_depth = BitDepth::Two;
    let kt2 = store
        .upsert_screen(kt2_in, now + Duration::minutes(1))
        .unwrap();
    assert_eq!(kt2.kind, ScreenKind::Svg);
    assert_eq!(kt2.bit_depth, BitDepth::Two);

    let kt3 = store
        .rollback_screen(
            "kind-test",
            1,
            RevisionAuthor::Mcp,
            None,
            now + Duration::minutes(2),
        )
        .unwrap();
    assert_eq!(kt3.current_revision, 3);
    assert_eq!(kt3.kind, ScreenKind::Dsl);
    assert_eq!(kt3.dither, DitherMode::Threshold);
    assert_eq!(kt3.bit_depth, BitDepth::One);
    assert_eq!(kt3.definition_json, r#"{"v":1}"#);

    // Delete with force=true succeeds and cleans up webhook alert + scoped token
    store.delete_screen("homelab", true).unwrap();
    assert!(store.get_screen_by_slug("homelab").unwrap().is_none());
    assert!(
        !store
            .list_active_alerts(None, now + Duration::minutes(9))
            .unwrap()
            .iter()
            .any(|a| a.key == "webhook:homelab")
    );
    assert!(
        store
            .verify_token(
                &wh_tok.plaintext_token,
                TokenScope::Webhook,
                Some("homelab"),
                now + Duration::minutes(9),
            )
            .is_err()
    );
}

#[test]
fn model_timezone_resolution_and_device_log_ring_buffer() {
    let store = Store::open_in_memory().unwrap();
    // 2026-06-16 03:00 UTC == 2026-06-15 23:00 America/Toronto (EDT = UTC-4)
    let utc_now = Utc.with_ymd_and_hms(2026, 6, 16, 3, 0, 0).unwrap();

    let mut dev_in = RegisterDeviceInput::new("AA:BB:CC:DD:EE:03", "Kitchen");
    dev_in.timezone = Some("America/Toronto".to_owned());
    dev_in.quiet_start_hour = Some(22);
    dev_in.quiet_end_hour = Some(6);
    dev_in.default_refresh_secs = 900;
    dev_in.quiet_refresh_secs = 3600;
    let reg = store.register_device(dev_in, utc_now).unwrap();

    let screen = store
        .upsert_screen(sample_screen_input("weather", "{}", "{}", false), utc_now)
        .unwrap();
    store
        .set_playlist(
            &reg.device.id,
            SetPlaylistInput {
                items: vec![SetPlaylistItemInput {
                    screen_id: screen.id.clone(),
                    enabled: true,
                    start_hour: None,
                    end_hour: None,
                    days_mask: DAYS_MASK_ALL,
                }],
                ..Default::default()
            },
            utc_now,
        )
        .unwrap();

    // At 03:00 UTC = 23:00 EDT -> inside [22, 6) quiet hours -> 3600s
    let wake = store
        .evaluate_and_advance_wake(&reg.device.id, utc_now, "UTC")
        .unwrap();
    assert_eq!(wake.decision.refresh_rate_secs, 3600);
    assert_eq!(wake.device.last_seen_at, Some(utc_now));

    // Device log ring buffer retains only latest 5 entries when max_entries = 5
    for i in 0..8 {
        store
            .append_device_log(
                &reg.device.id,
                &format!(r#"{{"seq":{i}}}"#),
                utc_now + Duration::seconds(i),
                5,
            )
            .unwrap();
    }
    let logs = store.list_device_logs(&reg.device.id, 20).unwrap();
    assert_eq!(logs.len(), 5);
    assert_eq!(logs[0].payload_json, r#"{"seq":7}"#);
    assert_eq!(logs[4].payload_json, r#"{"seq":3}"#);
}

#[test]
fn model_inv_sec_03_concurrent_pending_auth_single_use_and_queries() {
    let db_path = std::env::temp_dir().join(format!("vellum-oidc-{}.db", uuid::Uuid::new_v4()));
    let setup = Store::open(&db_path).unwrap();
    let now = base_time();

    let reg = setup
        .register_device(RegisterDeviceInput::new("aa:11:22:33:44:55", "Living"), now)
        .unwrap();
    assert_eq!(
        setup
            .find_device_by_mac("AA:11:22:33:44:55")
            .unwrap()
            .unwrap()
            .id,
        reg.device.id
    );
    assert_eq!(setup.list_devices().unwrap().len(), 1);

    let _s = setup
        .upsert_screen(sample_screen_input("dash", "{}", "{}", false), now)
        .unwrap();
    assert_eq!(setup.list_screens().unwrap().len(), 1);

    let _tok = setup
        .create_token("mcp-1", TokenScope::Mcp, None, now)
        .unwrap();
    assert_eq!(setup.list_tokens().unwrap().len(), 1);

    // Record 3 telemetry samples & verify newest-first ordering + hysteresis band
    let o1 = setup
        .record_telemetry_and_maintain_battery_pin(
            TelemetryInput {
                device_id: reg.device.id.clone(),
                battery_voltage: Some(3.25),
                rssi: Some(-70),
                fw_version: Some("1.8.22".to_owned()),
                screen_id: None,
            },
            DEFAULT_CRITICAL_BATTERY_VOLTS,
            now,
        )
        .unwrap();
    assert_eq!(o1.battery_action, BatteryPinAction::UpsertCriticalPin);

    let o2 = setup
        .record_telemetry_and_maintain_battery_pin(
            TelemetryInput {
                device_id: reg.device.id.clone(),
                battery_voltage: Some(3.38),
                rssi: Some(-68),
                fw_version: Some("1.8.22".to_owned()),
                screen_id: None,
            },
            DEFAULT_CRITICAL_BATTERY_VOLTS,
            now + Duration::minutes(1),
        )
        .unwrap();
    assert_eq!(o2.battery_action, BatteryPinAction::None);

    let o3 = setup
        .record_telemetry_and_maintain_battery_pin(
            TelemetryInput {
                device_id: reg.device.id.clone(),
                battery_voltage: Some(3.45),
                rssi: Some(-65),
                fw_version: Some("1.8.22".to_owned()),
                screen_id: None,
            },
            DEFAULT_CRITICAL_BATTERY_VOLTS,
            now + Duration::minutes(2),
        )
        .unwrap();
    assert_eq!(o3.battery_action, BatteryPinAction::ClearCriticalPin);

    let recent = setup.get_recent_telemetry(&reg.device.id, 2).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].battery_voltage, Some(3.45));
    assert_eq!(recent[1].battery_voltage, Some(3.38));

    // Concurrent single-use OIDC pending auth consume: exactly 1 of 4 threads wins.
    let state = "race_state_secret_token";
    setup
        .insert_pending_auth(
            state,
            "nonce-race",
            "pkce-race",
            "/admin",
            now + Duration::minutes(10),
            now,
        )
        .unwrap();
    drop(setup);

    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let path = db_path.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let store = Store::open(&path).unwrap();
            barrier.wait();
            store
                .consume_pending_auth(state, now + Duration::seconds(30))
                .unwrap()
                .is_some()
        }));
    }
    let winners: usize = handles
        .into_iter()
        .map(|h| usize::from(h.join().unwrap()))
        .sum();
    assert_eq!(
        winners, 1,
        "exactly one thread must consume pending OIDC auth"
    );

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));
}

// -----------------------------------------------------------------------------
// Proptest Command-Sequence Stateful Model against Real `:memory:` SQLite
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum StoreCmd {
    Wake,
    AdvanceMins(i64),
    PinAlert {
        slot: u8,
        critical: bool,
        device_scoped: bool,
        ttl_mins: Option<i64>,
    },
    ClearAlert {
        slot: u8,
    },
    BatteryVoltage {
        millivolts: u16,
    },
    WebhookPush {
        down_count: u8,
    },
    UpsertScreenDef {
        version: u8,
    },
    RollbackToRev1,
    ToggleSecondScreen {
        enabled: bool,
    },
}

fn store_cmd_strategy() -> impl Strategy<Value = StoreCmd> {
    prop_oneof![
        4 => Just(StoreCmd::Wake),
        2 => (1i64..=120).prop_map(StoreCmd::AdvanceMins),
        2 => (0u8..3, any::<bool>(), any::<bool>(), prop::option::of(5i64..=60)).prop_map(
            |(slot, critical, device_scoped, ttl_mins)| StoreCmd::PinAlert {
                slot,
                critical,
                device_scoped,
                ttl_mins,
            },
        ),
        2 => (0u8..3).prop_map(|slot| StoreCmd::ClearAlert { slot }),
        2 => (3000u16..=4200).prop_map(|millivolts| StoreCmd::BatteryVoltage { millivolts }),
        2 => (0u8..=3).prop_map(|down_count| StoreCmd::WebhookPush { down_count }),
        1 => (1u8..=50).prop_map(|version| StoreCmd::UpsertScreenDef { version }),
        1 => Just(StoreCmd::RollbackToRev1),
        1 => any::<bool>().prop_map(|enabled| StoreCmd::ToggleSecondScreen { enabled }),
    ]
}

proptest! {
    #[test]
    fn model_proptest_store_command_sequences(
        cmds in prop::collection::vec(store_cmd_strategy(), 1..30)
    ) {
        let store = Store::open_in_memory().unwrap();
        let mut now = base_time();

        let mut dev_in = RegisterDeviceInput::new("AA:BB:CC:DD:EE:55", "PropTest");
        dev_in.default_refresh_secs = 900;
        dev_in.quiet_start_hour = Some(22);
        dev_in.quiet_end_hour = Some(6);
        dev_in.quiet_refresh_secs = 3600;
        let reg = store.register_device(dev_in, now).unwrap();

        let s0 = store
            .upsert_screen(
                sample_screen_input("primary", r#"{"v":0}"#, r#"{"down_count":0}"#, true),
                now,
            )
            .unwrap();
        let s1 = store
            .upsert_screen(
                sample_screen_input("secondary", r#"{"v":0}"#, r#"{}"#, false),
                now,
            )
            .unwrap();

        let mut second_enabled = true;
        store
            .set_playlist(
                &reg.device.id,
                SetPlaylistInput {
                    items: vec![
                        SetPlaylistItemInput {
                            screen_id: s0.id.clone(),
                            enabled: true,
                            start_hour: None,
                            end_hour: None,
                            days_mask: DAYS_MASK_ALL,
                        },
                        SetPlaylistItemInput {
                            screen_id: s1.id.clone(),
                            enabled: second_enabled,
                            start_hour: None,
                            end_hour: None,
                            days_mask: DAYS_MASK_ALL,
                        },
                    ],
                    ..Default::default()
                },
                now,
            )
            .unwrap();

        let mut expected_rev: i64 = 1;
        let mut battery_pin_active = false;
        let battery_key = format!("battery:{}", reg.device.id);

        for cmd in cmds {
            match cmd {
                StoreCmd::AdvanceMins(mins) => {
                    now += Duration::minutes(mins);
                    // Re-sync battery pin expectation if 24h TTL expired.
                    let active_keys: Vec<String> = store
                        .list_active_alerts(Some(&reg.device.id), now)
                        .unwrap()
                        .into_iter()
                        .map(|a| a.key)
                        .collect();
                    battery_pin_active = active_keys.contains(&battery_key);
                }
                StoreCmd::Wake => {
                    let cursor_before = store.get_playlist(&reg.device.id).unwrap().cursor_index;
                    let active_alerts = store.list_active_alerts(Some(&reg.device.id), now).unwrap();
                    let wake = store
                        .evaluate_and_advance_wake(&reg.device.id, now, "UTC")
                        .unwrap();
                    let cursor_after = store.get_playlist(&reg.device.id).unwrap().cursor_index;

                    // INV-FW-01 checked via DisplayResponse construction
                    let resp = DisplayResponse::new(
                        "http://example.invalid/screens/0123456789abcdef.png".to_owned(),
                        "0123456789abcdef.png".to_owned(),
                        wake.decision.refresh_rate_secs,
                    );
                    prop_assert!(!resp.update_firmware());
                    prop_assert!(!resp.reset_firmware());

                    if !active_alerts.is_empty() {
                        // INV-SCHED-01, INV-SCHED-02, INV-SCHED-03
                        prop_assert_eq!(wake.decision.state, SchedulerState::AlertOverride);
                        prop_assert_eq!(cursor_after, cursor_before);
                        prop_assert!(
                            wake.decision.refresh_rate_secs
                                <= reg.device.default_refresh_secs.min(ALERT_MAX_REFRESH_SECS)
                        );
                        match wake.decision.selection {
                            ScheduleSelection::AlertPin(pin) => {
                                prop_assert_eq!(pin.id, active_alerts[0].id.clone());
                            }
                            other => prop_assert!(false, "expected AlertPin, got {:?}", other),
                        }
                    } else {
                        let enabled_count = if second_enabled { 2 } else { 1 };
                        prop_assert_eq!(wake.decision.state, SchedulerState::EligibleWindow);
                        let expected_next = ((cursor_before % enabled_count) + 1) % enabled_count;
                        prop_assert_eq!(cursor_after, expected_next);
                        prop_assert!(wake.screen.is_some());
                    }
                }
                StoreCmd::PinAlert {
                    slot,
                    critical,
                    device_scoped,
                    ttl_mins,
                } => {
                    store
                        .upsert_alert_pin(
                            UpsertAlertPinInput {
                                device_id: if device_scoped {
                                    Some(reg.device.id.clone())
                                } else {
                                    None
                                },
                                key: format!("manual:slot-{slot}"),
                                title: format!("Alert {slot}"),
                                message: "msg".to_owned(),
                                severity: if critical {
                                    AlertSeverity::Critical
                                } else {
                                    AlertSeverity::Warn
                                },
                                screen_id: None,
                                expires_at: ttl_mins.map(|m| now + Duration::minutes(m)),
                            },
                            now,
                        )
                        .unwrap();
                }
                StoreCmd::ClearAlert { slot } => {
                    store
                        .clear_alert_pin(&format!("manual:slot-{slot}"), now)
                        .unwrap();
                }
                StoreCmd::BatteryVoltage { millivolts } => {
                    let volts = f64::from(millivolts) / 1000.0;
                    let outcome = store
                        .record_telemetry_and_maintain_battery_pin(
                            TelemetryInput {
                                device_id: reg.device.id.clone(),
                                battery_voltage: Some(volts),
                                rssi: Some(-60),
                                fw_version: Some("1.8.22".to_owned()),
                                screen_id: None,
                            },
                            DEFAULT_CRITICAL_BATTERY_VOLTS,
                            now,
                        )
                        .unwrap();

                    // INV-SCHED-07 hysteresis verification
                    if volts < DEFAULT_CRITICAL_BATTERY_VOLTS {
                        prop_assert_eq!(outcome.battery_action, BatteryPinAction::UpsertCriticalPin);
                        battery_pin_active = true;
                    } else if volts >= DEFAULT_CRITICAL_BATTERY_VOLTS + 0.15 && battery_pin_active {
                        prop_assert_eq!(outcome.battery_action, BatteryPinAction::ClearCriticalPin);
                        battery_pin_active = false;
                    } else {
                        prop_assert_eq!(outcome.battery_action, BatteryPinAction::None);
                    }
                    let active_keys: Vec<String> = store
                        .list_active_alerts(Some(&reg.device.id), now)
                        .unwrap()
                        .into_iter()
                        .map(|a| a.key)
                        .collect();
                    prop_assert_eq!(active_keys.contains(&battery_key), battery_pin_active);
                }
                StoreCmd::WebhookPush { down_count } => {
                    let non_webhook_before: Vec<String> = store
                        .list_active_alerts(Some(&reg.device.id), now)
                        .unwrap()
                        .into_iter()
                        .filter(|a| a.key != "webhook:primary")
                        .map(|a| a.key)
                        .collect();

                    let payload = format!(r#"{{"down_count":{down_count}}}"#);
                    let res = store
                        .apply_webhook_push("primary", &payload, now)
                        .unwrap();

                    // INV-REV-01: webhook push NEVER increments revision
                    prop_assert_eq!(res.screen.current_revision, expected_rev);
                    prop_assert_eq!(
                        store.list_revisions(&s0.id, 100).unwrap().len() as i64,
                        expected_rev
                    );

                    // INV-WH-01: non-webhook alerts untouched
                    let non_webhook_after: Vec<String> = store
                        .list_active_alerts(Some(&reg.device.id), now)
                        .unwrap()
                        .into_iter()
                        .filter(|a| a.key != "webhook:primary")
                        .map(|a| a.key)
                        .collect();
                    prop_assert_eq!(non_webhook_after, non_webhook_before);
                }
                StoreCmd::UpsertScreenDef { version } => {
                    let updated = store
                        .upsert_screen(
                            sample_screen_input(
                                "primary",
                                &format!(r#"{{"v":{version}}}"#),
                                r#"{"down_count":0}"#,
                                true,
                            ),
                            now,
                        )
                        .unwrap();
                    expected_rev += 1;
                    prop_assert_eq!(updated.current_revision, expected_rev);
                }
                StoreCmd::RollbackToRev1 => {
                    let rolled = store
                        .rollback_screen("primary", 1, RevisionAuthor::Ui, None, now)
                        .unwrap();
                    expected_rev += 1;
                    prop_assert_eq!(rolled.current_revision, expected_rev);
                    prop_assert_eq!(rolled.definition_json, r#"{"v":0}"#);
                }
                StoreCmd::ToggleSecondScreen { enabled } => {
                    second_enabled = enabled;
                    store
                        .set_playlist(
                            &reg.device.id,
                            SetPlaylistInput {
                                items: vec![
                                    SetPlaylistItemInput {
                                        screen_id: s0.id.clone(),
                                        enabled: true,
                                        start_hour: None,
                                        end_hour: None,
                                        days_mask: DAYS_MASK_ALL,
                                    },
                                    SetPlaylistItemInput {
                                        screen_id: s1.id.clone(),
                                        enabled: second_enabled,
                                        start_hour: None,
                                        end_hour: None,
                                        days_mask: DAYS_MASK_ALL,
                                    },
                                ],
                                ..Default::default()
                            },
                            now,
                        )
                        .unwrap();
                    // INV-REV-02: if second screen is disabled, deleting primary without force MUST fail.
                    if !second_enabled {
                        prop_assert!(matches!(
                            store.delete_screen("primary", false),
                            Err(StoreError::Conflict(_))
                        ));
                    }
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// TLA+ JSON Trace Replay Test (Anti-Drift Binding)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TraceFile {
    traces: Vec<SchedulerTrace>,
}

#[derive(Debug, Deserialize)]
struct SchedulerTrace {
    name: String,
    device_id: String,
    default_refresh_secs: u32,
    quiet_start_hour: Option<u8>,
    quiet_end_hour: Option<u8>,
    quiet_refresh_secs: u32,
    playlist_items: Vec<TracePlaylistItem>,
    steps: Vec<TraceStep>,
}

#[derive(Debug, Deserialize)]
struct TracePlaylistItem {
    id: String,
    screen_id: String,
    position: i64,
    enabled: bool,
    start_hour: Option<u8>,
    end_hour: Option<u8>,
    days_mask: u8,
}

#[derive(Debug, Deserialize)]
struct TraceAlert {
    id: String,
    device_id: Option<String>,
    key: String,
    severity: AlertSeverity,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    cleared_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ExpectedSelection {
    Alert { id: String },
    Screen { id: String },
    Empty,
}

#[derive(Debug, Deserialize)]
struct TraceStep {
    action: String,
    now_rfc3339: DateTime<Utc>,
    cursor_before: usize,
    alerts: Vec<TraceAlert>,
    expected_state: SchedulerState,
    expected_selection: ExpectedSelection,
    expected_cursor_after: usize,
    expected_refresh_rate: u32,
}

#[test]
fn model_replay_tla_scheduler_traces() {
    let trace_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/tla/traces/scheduler_traces.json");
    let raw = std::fs::read_to_string(&trace_path).unwrap_or_else(|e| {
        panic!(
            "failed to read TLA+ trace file '{}': {e}",
            trace_path.display()
        )
    });
    let file: TraceFile = serde_json::from_str(&raw).expect("valid trace JSON");
    assert!(
        !file.traces.is_empty(),
        "scheduler_traces.json must contain at least one trace"
    );

    for trace in &file.traces {
        let items: Vec<PlaylistItem> = trace
            .playlist_items
            .iter()
            .map(|it| PlaylistItem {
                id: it.id.clone(),
                playlist_id: "pl-trace".to_owned(),
                screen_id: it.screen_id.clone(),
                position: it.position,
                enabled: it.enabled,
                start_hour: it.start_hour,
                end_hour: it.end_hour,
                days_mask: it.days_mask,
            })
            .collect();

        for (step_idx, step) in trace.steps.iter().enumerate() {
            let alerts: Vec<AlertPin> = step
                .alerts
                .iter()
                .map(|a| AlertPin {
                    id: a.id.clone(),
                    device_id: a.device_id.clone(),
                    key: a.key.clone(),
                    title: format!("Trace alert {}", a.id),
                    message: "trace".to_owned(),
                    severity: a.severity,
                    screen_id: None,
                    expires_at: a.expires_at,
                    created_at: a.created_at,
                    cleared_at: a.cleared_at,
                })
                .collect();

            let input = ScheduleInput {
                device_id: trace.device_id.clone(),
                now_local: step.now_rfc3339,
                default_refresh_secs: trace.default_refresh_secs,
                quiet_window: TimeWindow {
                    start_hour: trace.quiet_start_hour,
                    end_hour: trace.quiet_end_hour,
                },
                quiet_refresh_secs: trace.quiet_refresh_secs,
                cursor_index: step.cursor_before,
                playlist_items: items.clone(),
                alert_pins: alerts,
            };

            let decision = evaluate_schedule(&input);

            assert_eq!(
                decision.state, step.expected_state,
                "trace '{}' step {} ({}): state mismatch",
                trace.name, step_idx, step.action
            );
            assert_eq!(
                decision.next_cursor_index, step.expected_cursor_after,
                "trace '{}' step {} ({}): cursor mismatch",
                trace.name, step_idx, step.action
            );
            assert_eq!(
                decision.refresh_rate_secs, step.expected_refresh_rate,
                "trace '{}' step {} ({}): refresh_rate mismatch",
                trace.name, step_idx, step.action
            );

            match (&step.expected_selection, &decision.selection) {
                (ExpectedSelection::Alert { id }, ScheduleSelection::AlertPin(pin)) => {
                    assert_eq!(
                        &pin.id, id,
                        "trace '{}' step {} ({}): alert id mismatch",
                        trace.name, step_idx, step.action
                    );
                }
                (ExpectedSelection::Screen { id }, ScheduleSelection::Screen { screen_id, .. }) => {
                    assert_eq!(
                        screen_id, id,
                        "trace '{}' step {} ({}): screen id mismatch",
                        trace.name, step_idx, step.action
                    );
                }
                (ExpectedSelection::Empty, ScheduleSelection::EmptyFallback) => {}
                (expected, actual) => panic!(
                    "trace '{}' step {} ({}): expected selection {:?}, got {:?}",
                    trace.name, step_idx, step.action, expected, actual
                ),
            }

            // INV-FW-01 enforced on every replayed step.
            let resp = DisplayResponse::new(
                "http://192.0.2.10:2300/screens/0123456789abcdef.png".to_owned(),
                "0123456789abcdef.png".to_owned(),
                decision.refresh_rate_secs,
            );
            assert!(!resp.update_firmware());
            assert!(!resp.reset_firmware());
        }
    }
}

#[test]
fn model_weather_and_webhooks_preserve_history_and_respect_repurposed_screens() {
    let store = Store::open_in_memory().unwrap();
    let now = base_time();
    let mut input = sample_screen_input("weather", "{}", "{}", false);
    input.kind = ScreenKind::Preset;
    input.preset_name = Some("weather".into());
    let screen = store.upsert_screen(input, now).unwrap();
    for i in 0..100 {
        let data = format!(r#"{{"temperature":{i}}}"#);
        let update = store
            .apply_webhook_push_if_preset("weather", "weather", &data, now)
            .unwrap()
            .unwrap();
        assert_eq!(update.screen.current_revision, 1);
        let push = store.apply_webhook_push("weather", &data, now).unwrap();
        assert_eq!(push.screen.content_hash, update.screen.content_hash);
    }
    assert_eq!(store.list_revisions(&screen.id, 100).unwrap().len(), 1);
    for _ in 0..52 {
        store
            .upsert_screen(sample_screen_input("weather", "{}", "{}", false), now)
            .unwrap();
    }
    assert!(
        store
            .apply_webhook_push_if_preset("weather", "weather", r#"{"temp":1}"#, now)
            .unwrap()
            .is_none()
    );
    let rows = store.list_revisions(&screen.id, 100).unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!((rows[0].revision, rows[49].revision), (53, 4));
}

#[test]
fn model_capacity_preserves_in_flight_logins_and_new_clients() {
    let store = Store::open_in_memory().unwrap();
    let now = base_time();
    for i in 0..=256 {
        let result = store.insert_pending_auth(
            &format!("login-{i}"),
            "nonce",
            "verifier",
            "/",
            now + Duration::minutes(10),
            now,
        );
        assert_eq!(result.is_ok(), i < 256);
    }
    assert!(
        store
            .consume_pending_auth("login-0", now)
            .unwrap()
            .is_some()
    );
    let urls = ["https://example.com/callback".to_owned()];
    for i in 0..=64 {
        assert_eq!(
            store
                .register_oauth_client(&format!("client-{i}"), &urls, now)
                .is_ok(),
            i < 64
        );
    }
    store
        .register_oauth_client("later", &urls, now + Duration::minutes(16))
        .unwrap();
}

#[test]
fn model_named_sources_share_live_values_across_revisions() {
    use serde_json::json;
    let store = Store::open_in_memory().unwrap();
    let now = base_time();
    for invalid in ["", "a..b", ".a", "a.", "a/b", "A", "../file"] {
        assert!(store.upsert_source(invalid, None).is_err());
    }
    store.upsert_source("office.power", Some(60)).unwrap();
    let def = json!({"title":"Energy","body":{"type":"metric","label":"Power","value":{"source":"office.power","path":"meters.0.kw","fallback":"offline"}}});
    let resolve = |time| {
        let mut v = def.clone();
        store.resolve_layout(&mut v, time).unwrap();
        let doc: vellum_core::dsl::ScreenDoc = serde_json::from_value(v.clone()).unwrap();
        doc.validate().unwrap();
        v["body"]["value"].clone()
    };
    assert_eq!(resolve(now), "offline");
    for slug in ["desk", "kitchen"] {
        store
            .upsert_screen(
                sample_screen_input(slug, &def.to_string(), "{}", false),
                now,
            )
            .unwrap();
    }
    store
        .push_source("office.power", &json!({"meters":[{"kw":1.25}]}), None, now)
        .unwrap();
    assert_eq!(resolve(now), "1.25");
    assert_eq!(resolve(now + Duration::seconds(60)), "1.25 (stale)");
    assert_eq!(store.list_sources(now).unwrap()[0].screen_count, 2);
    store
        .upsert_screen(sample_screen_input("desk", "{}", "{}", false), now)
        .unwrap();
    store.delete_screen("kitchen", false).unwrap();
    store
        .push_source("office.power", &json!({"meters":[{"kw":2}]}), None, now)
        .unwrap();
    let restored = store
        .rollback_screen("desk", 1, RevisionAuthor::Mcp, None, now)
        .unwrap();
    assert_eq!(restored.current_revision, 3);
    assert_eq!(restored.definition_json, def.to_string());
    assert_eq!(resolve(now), "2");
    assert!(store.delete_source("office.power", now).is_err());
    store
        .rollback_screen("desk", 2, RevisionAuthor::Mcp, None, now)
        .unwrap();
    store.delete_source("office.power", now).unwrap();
    assert!(
        store
            .rollback_screen("desk", 1, RevisionAuthor::Mcp, None, now)
            .is_err()
    );
    assert_eq!(
        store
            .get_screen_by_slug("desk")
            .unwrap()
            .unwrap()
            .current_revision,
        4
    );
}

#[test]
fn model_polled_sources_schedule_redact_headers_and_preserve_data_on_error() {
    use crate::{PollConfig, PollPatch};
    use serde_json::json;
    use std::collections::BTreeMap;

    let store = Store::open_in_memory().unwrap();
    let now = base_time();

    // Validation rejects bad schemes, credentials in URL, out-of-range intervals, and forbidden headers.
    assert!(
        store
            .upsert_source_with_poll(
                "weather.local",
                Some(3600),
                PollPatch::Set(PollConfig {
                    url: "ftp://example.com/data".into(),
                    interval_secs: 300,
                    headers: None,
                }),
            )
            .is_err()
    );
    assert!(
        store
            .upsert_source_with_poll(
                "weather.local",
                Some(3600),
                PollPatch::Set(PollConfig {
                    url: "https://user:pass@api.example.com/data".into(),
                    interval_secs: 300,
                    headers: None,
                }),
            )
            .is_err()
    );
    assert!(
        store
            .upsert_source_with_poll(
                "weather.local",
                Some(3600),
                PollPatch::Set(PollConfig {
                    url: "https://api.example.com/data".into(),
                    interval_secs: 10,
                    headers: None,
                }),
            )
            .is_err()
    );
    assert!(
        store
            .upsert_source_with_poll(
                "weather.local",
                Some(3600),
                PollPatch::Set(PollConfig {
                    url: "https://api.example.com/data".into(),
                    interval_secs: 300,
                    headers: Some(BTreeMap::from([("Host".into(), "evil.test".into())])),
                }),
            )
            .is_err()
    );

    // Configure valid polled source with write-only secret header.
    store
        .upsert_source_with_poll(
            "weather.local",
            Some(3600),
            PollPatch::Set(PollConfig {
                url: "https://api.open-meteo.com/v1/forecast?latitude=45.5&longitude=-73.5".into(),
                interval_secs: 1800,
                headers: Some(BTreeMap::from([(
                    "X-Api-Key".into(),
                    "super-secret-value".into(),
                )])),
            }),
        )
        .unwrap();

    // Newly configured polled source is immediately due and redacts header values in SourceInfo.
    let due = store.list_due_poll_sources(now, 10).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].name, "weather.local");
    assert_eq!(
        due[0].headers.get("X-Api-Key").map(String::as_str),
        Some("super-secret-value")
    );
    let (info, _) = store.get_source("weather.local", now).unwrap();
    assert_eq!(info.poll_header_names, vec!["X-Api-Key".to_owned()]);
    assert!(
        !serde_json::to_string(&info)
            .unwrap()
            .contains("super-secret-value")
    );

    // Updating URL/interval with headers: None preserves existing headers.
    store
        .upsert_source_with_poll(
            "weather.local",
            Some(3600),
            PollPatch::Set(PollConfig {
                url: "https://api.open-meteo.com/v1/forecast?latitude=45.45&longitude=-73.29"
                    .into(),
                interval_secs: 900,
                headers: None,
            }),
        )
        .unwrap();
    assert_eq!(
        store
            .get_poll_job("weather.local")
            .unwrap()
            .unwrap()
            .headers
            .get("X-Api-Key")
            .map(String::as_str),
        Some("super-secret-value")
    );

    // Record poll success schedules next_poll_at and removes from immediate due queue.
    let next = now + Duration::seconds(900);
    assert!(
        store
            .record_poll_success("weather.local", &json!({"temp": 21.5}), now, next)
            .unwrap()
    );
    assert!(
        store
            .list_due_poll_sources(now + Duration::seconds(10), 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.list_due_poll_sources(next, 10).unwrap().len(), 1);

    // Poll error records last_poll_error while keeping last good data intact.
    let next2 = next + Duration::seconds(900);
    assert!(
        store
            .record_poll_error("weather.local", "HTTP 502 Bad Gateway", next, next2)
            .unwrap()
    );
    let (info_err, data_err) = store.get_source("weather.local", next).unwrap();
    assert_eq!(
        info_err.last_poll_error.as_deref(),
        Some("HTTP 502 Bad Gateway")
    );
    assert_eq!(data_err, json!({"temp": 21.5}));

    // PollPatch::Keep preserves poll config when updating stale_after_secs.
    store.upsert_source("weather.local", Some(7200)).unwrap();
    assert!(store.get_poll_job("weather.local").unwrap().is_some());

    // PollPatch::Clear disables polling and wipes headers while keeping live data.
    store
        .upsert_source_with_poll("weather.local", Some(7200), PollPatch::Clear)
        .unwrap();
    assert!(store.get_poll_job("weather.local").unwrap().is_none());
    let (info_cleared, data_cleared) = store.get_source("weather.local", next).unwrap();
    assert!(info_cleared.poll_url.is_none());
    assert!(info_cleared.poll_header_names.is_empty());
    assert_eq!(data_cleared, json!({"temp": 21.5}));
}
