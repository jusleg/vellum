use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;
use vellum_core::types::{AlertSeverity, TokenScope};
use vellum_core::{DAYS_MASK_ALL, MAX_WEBHOOK_BYTES};
use vellum_render::Renderer;
use vellum_server::cache::PngCache;
use vellum_server::config::{AuthMode, ServerConfig};
use vellum_server::metrics::{Metrics, metrics_router};
use vellum_server::routes::app_router;
use vellum_server::state::AppState;
use vellum_store::{
    RegisterDeviceInput, SetPlaylistInput, SetPlaylistItemInput, Store, UpsertAlertPinInput,
};

struct TestHarness {
    app_url: String,
    metrics_url: String,
    state: Arc<AppState>,
    client: reqwest::Client,
    temp_dir: PathBuf,
    _app_handle: tokio::task::JoinHandle<()>,
    _metrics_handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        self._app_handle.abort();
        self._metrics_handle.abort();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_test_server(allow_device_setup: bool) -> TestHarness {
    let temp_dir = std::env::temp_dir().join(format!("vellum-it-{}", Uuid::new_v4()));
    let screens_dir = temp_dir.join("screens");
    std::fs::create_dir_all(&screens_dir).unwrap();

    let app_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app_addr = app_listener.local_addr().unwrap();
    let metrics_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metrics_addr = metrics_listener.local_addr().unwrap();

    let app_url = format!("http://{app_addr}");
    let metrics_url = format!("http://{metrics_addr}");

    let config = ServerConfig {
        bind_addr: app_addr,
        metrics_bind_addr: metrics_addr,
        public_base_url: app_url.clone(),
        device_base_url: app_url.clone(),
        data_dir: temp_dir.clone(),
        timezone: "UTC".to_owned(),
        allow_device_setup,
        allow_private_poll_urls: false,
        allow_loopback_poll_urls: false,
        low_battery_volts: 3.45,
        critical_battery_volts: 3.30,
        auth_mode: AuthMode::None,
        oidc: None,
    };

    let store = Store::open_in_memory().unwrap();
    let cache = PngCache::new(&screens_dir).unwrap();
    let renderer = Renderer::new();
    let metrics = Arc::new(Metrics::new());

    let state = Arc::new(AppState::new(
        config,
        store,
        renderer,
        cache,
        Arc::clone(&metrics),
    ));
    state.seed_default_screens_if_empty(Utc::now()).unwrap();

    let app = app_router(Arc::clone(&state));
    let app_handle = tokio::spawn(async move {
        let _ = axum::serve(
            app_listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    let metrics_app = metrics_router(metrics);
    let metrics_handle = tokio::spawn(async move {
        let _ = axum::serve(metrics_listener, metrics_app).await;
    });

    TestHarness {
        app_url,
        metrics_url,
        state,
        client: reqwest::Client::new(),
        temp_dir,
        _app_handle: app_handle,
        _metrics_handle: metrics_handle,
    }
}

fn assert_inv_fw_01(body: &Value) {
    assert_eq!(
        body["update_firmware"],
        Value::Bool(false),
        "INV-FW-01 violated"
    );
    assert_eq!(
        body["reset_firmware"],
        Value::Bool(false),
        "INV-FW-01 violated"
    );
    assert!(
        body["firmware_url"].is_null(),
        "INV-FW-01 firmware_url must be null"
    );
}

#[tokio::test]
async fn health_setup_and_dedicated_metrics_isolation() {
    let disabled = spawn_test_server(false).await;

    // /up healthcheck
    let up = disabled
        .client
        .get(format!("{}/up", disabled.app_url))
        .send()
        .await
        .unwrap();
    assert_eq!(up.status(), StatusCode::OK);

    // /metrics MUST NOT be served on the main public port
    let main_metrics = disabled
        .client
        .get(format!("{}/metrics", disabled.app_url))
        .send()
        .await
        .unwrap();
    assert_eq!(main_metrics.status(), StatusCode::NOT_FOUND);

    // /metrics IS served on dedicated VELLUM_METRICS_BIND_ADDR
    let internal_metrics = disabled
        .client
        .get(format!("{}/metrics", disabled.metrics_url))
        .send()
        .await
        .unwrap();
    assert_eq!(internal_metrics.status(), StatusCode::OK);
    let metrics_text = internal_metrics.text().await.unwrap();
    assert!(metrics_text.contains("vellum_active_alerts"));

    // /api/setup rejected when disabled
    let denied = disabled
        .client
        .get(format!("{}/api/setup", disabled.app_url))
        .header("ID", "AA:BB:CC:DD:EE:01")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    // /api/setup succeeds when enabled and serves valid PNG
    let enabled = spawn_test_server(true).await;
    let setup = enabled
        .client
        .get(format!("{}/api/setup", enabled.app_url))
        .header("ID", "AA:BB:CC:DD:EE:02")
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), StatusCode::OK);
    let body: Value = setup.json().await.unwrap();
    assert_eq!(body["status"], 200);
    let image_url = body["image_url"].as_str().unwrap();
    let img = enabled.client.get(image_url).send().await.unwrap();
    assert_eq!(img.status(), StatusCode::OK);
    assert_eq!(img.headers()["content-type"], "image/png");
    let png_bytes = img.bytes().await.unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Calling /api/setup again for an already-registered MAC (e.g. pre-registered in UI or
    // factory-reset TRMNL) re-pairs cleanly by rotating the API key while preserving settings.
    let first_key = body["api_key"].as_str().unwrap().to_owned();
    let first_friendly = body["friendly_id"].as_str().unwrap().to_owned();
    let repair = enabled
        .client
        .get(format!("{}/api/setup", enabled.app_url))
        .header("ID", "AA:BB:CC:DD:EE:02")
        .send()
        .await
        .unwrap();
    assert_eq!(repair.status(), StatusCode::OK);
    let repair_body: Value = repair.json().await.unwrap();
    let rotated_key = repair_body["api_key"].as_str().unwrap().to_owned();
    assert_ne!(rotated_key, first_key);
    assert_eq!(repair_body["friendly_id"], first_friendly);
    // Old key is revoked; rotated key authenticates /api/display cleanly.
    let old_disp = enabled
        .client
        .get(format!("{}/api/display", enabled.app_url))
        .header("Access-Token", &first_key)
        .send()
        .await
        .unwrap();
    assert_eq!(old_disp.status(), StatusCode::UNAUTHORIZED);
    let new_disp = enabled
        .client
        .get(format!("{}/api/display", enabled.app_url))
        .header("Access-Token", &rotated_key)
        .send()
        .await
        .unwrap();
    assert_eq!(new_disp.status(), StatusCode::OK);
}

#[tokio::test]
async fn device_display_auth_round_robin_alerts_battery_and_traversal_rejection() {
    let h = spawn_test_server(false).await;
    let now = Utc::now();

    let reg = h
        .state
        .store
        .register_device(
            RegisterDeviceInput::new("AA:BB:CC:DD:EE:10", "Desk OG"),
            now,
        )
        .unwrap();

    // Missing token -> 401
    let r = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Wrong token -> 401
    let r = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", "wrong-key")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Valid token + wrong ID MAC -> 401
    let r = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("ID", "11:22:33:44:55:66")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Empty playlist -> valid fallback screen + INV-FW-01
    let r = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("ID", "AA:BB:CC:DD:EE:10")
        .header("Battery-Voltage", "4.10")
        .header("RSSI", "-58")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let fallback_body: Value = r.json().await.unwrap();
    assert_inv_fw_01(&fallback_body);

    // Attach 2 screens to the playlist
    let s1 = h
        .state
        .store
        .get_screen_by_slug("homelab-command")
        .unwrap()
        .unwrap();
    let s2 = h
        .state
        .store
        .get_screen_by_slug("weather")
        .unwrap()
        .unwrap();
    h.state
        .store
        .set_playlist(
            &reg.device.id,
            SetPlaylistInput {
                items: vec![
                    SetPlaylistItemInput {
                        screen_id: s1.id.clone(),
                        enabled: true,
                        start_hour: None,
                        end_hour: None,
                        days_mask: DAYS_MASK_ALL,
                    },
                    SetPlaylistItemInput {
                        screen_id: s2.id.clone(),
                        enabled: true,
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

    // Wake #1 -> screen 1, fetch PNG & check immutable cache header
    let w1: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("Battery-Voltage", "4.05")
        .header("RSSI", "-55")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_inv_fw_01(&w1);
    let png_resp = h
        .client
        .get(w1["image_url"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(png_resp.status(), StatusCode::OK);
    assert_eq!(
        png_resp.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );

    // Pin critical alert -> preempts, caps refresh_rate <= 300, preserves cursor (INV-SCHED-01..02)
    h.state
        .store
        .upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: "manual:outage".to_owned(),
                title: "Service Down".to_owned(),
                message: "Primary service unreachable".to_owned(),
                severity: AlertSeverity::Critical,
                screen_id: None,
                expires_at: None,
            },
            now,
        )
        .unwrap();

    let w_alert: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_inv_fw_01(&w_alert);
    assert!(w_alert["refresh_rate"].as_u64().unwrap() <= 300);
    assert_ne!(w_alert["filename"], w1["filename"]);

    // Clear alert -> next wake serves screen 2 (cursor was preserved!)
    h.state
        .store
        .clear_alert_pin("manual:outage", Utc::now())
        .unwrap();
    let w2: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_inv_fw_01(&w2);
    assert_ne!(w2["filename"], w1["filename"]);
    assert_ne!(w2["filename"], w_alert["filename"]);

    // Critical battery hysteresis (INV-SCHED-07): 3.25V pins, 3.38V preserves, 3.46V clears
    let w_crit: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("Battery-Voltage", "3.25")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_inv_fw_01(&w_crit);
    assert!(w_crit["refresh_rate"].as_u64().unwrap() <= 300);

    let w_hyst: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("Battery-Voltage", "3.38")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(w_hyst["refresh_rate"].as_u64().unwrap() <= 300);

    let w_rec: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("Battery-Voltage", "3.46")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(w_rec["refresh_rate"].as_u64().unwrap(), 900);

    // POST /api/log -> 204
    let log_resp = h
        .client
        .post(format!("{}/api/log", h.app_url))
        .header("Access-Token", &reg.api_key)
        .json(&json!({ "log": { "logs_array": [{ "msg": "boot ok" }] } }))
        .send()
        .await
        .unwrap();
    assert_eq!(log_resp.status(), StatusCode::NO_CONTENT);

    // Path traversal & invalid filenames rejected (`INV-SEC-02`)
    for bad in ["..%2Fsecret.png", "INVALIDUPPERCASE0123.png", "short.png"] {
        let resp = h
            .client
            .get(format!("{}/screens/{bad}", h.app_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad}"
        );
    }

    // Check Prometheus telemetry metrics recorded
    let metrics_text = h
        .client
        .get(format!("{}/metrics", h.metrics_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics_text.contains("vellum_device_battery_volts"));
    assert!(metrics_text.contains("vellum_device_wakes_total"));
    assert!(metrics_text.contains("vellum_screen_render_duration_seconds"));
}

#[tokio::test]
async fn scoped_webhook_auth_size_limit_render_and_inv_wh_01() {
    let h = spawn_test_server(false).await;
    let now = Utc::now();

    let hook_tok = h
        .state
        .store
        .create_token(
            "command-hook",
            TokenScope::Webhook,
            Some("homelab-command"),
            now,
        )
        .unwrap();
    let mcp_tok = h
        .state
        .store
        .create_token("mcp-agent", TokenScope::Mcp, None, now)
        .unwrap();

    // Missing Bearer -> 401
    let r = h
        .client
        .post(format!("{}/api/webhooks/homelab-command", h.app_url))
        .json(&json!({ "down_count": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // MCP token rejected on webhook -> 401
    let r = h
        .client
        .post(format!("{}/api/webhooks/homelab-command", h.app_url))
        .bearer_auth(&mcp_tok.plaintext_token)
        .json(&json!({ "down_count": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Webhook token scoped to homelab-command rejected on weather -> 401
    let r = h
        .client
        .post(format!("{}/api/webhooks/weather", h.app_url))
        .bearer_auth(&hook_tok.plaintext_token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Payload > 128 KiB -> 413
    let huge = vec![b'a'; MAX_WEBHOOK_BYTES + 64];
    let r = h
        .client
        .post(format!("{}/api/webhooks/homelab-command", h.app_url))
        .bearer_auth(&hook_tok.plaintext_token)
        .body(huge)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Pin a manual alert first — webhook clear MUST NOT touch it (INV-WH-01)
    h.state
        .store
        .upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: "manual:keep-me".to_owned(),
                title: "Manual".to_owned(),
                message: "Must remain active".to_owned(),
                severity: AlertSeverity::Warn,
                screen_id: None,
                expires_at: None,
            },
            now,
        )
        .unwrap();

    // Valid webhook push with down_count=1 -> renders PNG + upserts webhook:homelab-command
    let r = h
        .client
        .post(format!("{}/api/webhooks/homelab-command", h.app_url))
        .bearer_auth(&hook_tok.plaintext_token)
        .json(&json!({
            "down_count": 1,
            "headline": "1 SERVICE DEGRADED",
            "services": [{ "label": "Edge Proxy", "up": false, "ping_ms": 0, "uptime_pct": 98.1 }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["slug"], "homelab-command");
    let hash = body["rendered_hash"].as_str().unwrap();
    assert_eq!(hash.len(), 64);

    // Both manual and webhook pins are active
    let active = h.state.store.list_active_alerts(None, Utc::now()).unwrap();
    assert!(active.iter().any(|a| a.key == "webhook:homelab-command"));
    assert!(active.iter().any(|a| a.key == "manual:keep-me"));

    // Push down_count=0 -> clears ONLY webhook:homelab-command, preserves manual:keep-me
    let r = h
        .client
        .post(format!("{}/api/webhooks/homelab-command", h.app_url))
        .bearer_auth(&hook_tok.plaintext_token)
        .json(&json!({ "down_count": 0 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let active = h.state.store.list_active_alerts(None, Utc::now()).unwrap();
    assert!(!active.iter().any(|a| a.key == "webhook:homelab-command"));
    assert!(active.iter().any(|a| a.key == "manual:keep-me"));

    // High-frequency webhook pushes did NOT append revision rows (still rev 1 from seed)
    let screen = h
        .state
        .store
        .get_screen_by_slug("homelab-command")
        .unwrap()
        .unwrap();
    assert_eq!(screen.current_revision, 1);

    // Webhook metric recorded
    let metrics_text = h
        .client
        .get(format!("{}/metrics", h.metrics_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics_text.contains("vellum_webhook_requests_total"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authentication_precedes_json_and_setup_limits_use_the_transport_peer() {
    let h = spawn_test_server(true).await;
    for path in ["/api/log", "/mcp", "/api/webhooks/weather"] {
        let response = h
            .client
            .post(format!("{}{path}", h.app_url))
            .header("Content-Type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    for n in 0..=10 {
        let response = h
            .client
            .get(format!("{}/api/setup", h.app_url))
            .header("X-Forwarded-For", format!("192.0.2.{n}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if n == 10 {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::BAD_REQUEST
            }
        );
    }
    assert!(
        h.client
            .get(format!("{}/up", h.app_url))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
}

#[tokio::test]
async fn cache_sweep_preserves_live_previews_and_unrelated_files() {
    let h = spawn_test_server(false).await;
    let response = h
        .client
        .get(format!("{}/", h.app_url))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(response.headers()["cache-control"], "no-store");
    let dir = h.state.cache.dir();
    let live = std::fs::read_dir(dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let orphan = dir.join(format!("{}.png", "a".repeat(64)));
    let other = dir.join("notes.txt");
    std::fs::write(&orphan, []).unwrap();
    std::fs::write(&other, []).unwrap();
    h.state.sweep_stale_pngs(300);
    assert!(orphan.exists());
    h.state.sweep_stale_pngs(0);
    assert!(!orphan.exists());
    assert!(live.exists() && other.exists());
}
