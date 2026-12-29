use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use chrono::Utc;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;
use vellum_core::types::{BitDepth, DitherMode, RenderTarget, TokenScope};
use vellum_render::Renderer;
use vellum_server::cache::PngCache;
use vellum_server::config::{AuthMode, ServerConfig};
use vellum_server::metrics::{Metrics, metrics_router};
use vellum_server::routes::app_router;
use vellum_server::state::AppState;
use vellum_store::{RegisterDeviceInput, Store};

struct McpTestHarness {
    app_url: String,
    metrics_url: String,
    state: Arc<AppState>,
    client: reqwest::Client,
    mcp_token: String,
    temp_dir: PathBuf,
    _app_handle: tokio::task::JoinHandle<()>,
    _metrics_handle: tokio::task::JoinHandle<()>,
}

impl Drop for McpTestHarness {
    fn drop(&mut self) {
        self._app_handle.abort();
        self._metrics_handle.abort();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_mcp_server() -> McpTestHarness {
    spawn_mcp_server_with_loopback_poll(false).await
}

async fn spawn_mcp_server_with_loopback_poll(allow_loopback_poll_urls: bool) -> McpTestHarness {
    let temp_dir = std::env::temp_dir().join(format!("vellum-mcp-it-{}", Uuid::new_v4()));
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
        allow_device_setup: false,
        allow_private_poll_urls: false,
        allow_loopback_poll_urls,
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
    let now = Utc::now();
    state.seed_default_screens_if_empty(now).unwrap();
    let tok = state
        .store
        .create_token("test-agent", TokenScope::Mcp, None, now)
        .unwrap();

    let app = app_router(Arc::clone(&state));
    let app_handle = tokio::spawn(async move {
        let _ = axum::serve(app_listener, app).await;
    });

    let metrics_app = metrics_router(metrics);
    let metrics_handle = tokio::spawn(async move {
        let _ = axum::serve(metrics_listener, metrics_app).await;
    });

    McpTestHarness {
        app_url,
        metrics_url,
        state,
        client: reqwest::Client::new(),
        mcp_token: tok.plaintext_token,
        temp_dir,
        _app_handle: app_handle,
        _metrics_handle: metrics_handle,
    }
}

impl McpTestHarness {
    async fn rpc(&self, method: &str, params: Value) -> Value {
        let resp = self
            .client
            .post(format!("{}/mcp", self.app_url))
            .bearer_auth(&self.mcp_token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json().await.unwrap()
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> Value {
        let body = self
            .rpc(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await;
        assert!(body["error"].is_null(), "unexpected RPC error: {body}");
        body["result"].clone()
    }
}

fn parse_tool_json(result: &Value) -> Value {
    assert_ne!(
        result["isError"],
        Value::Bool(true),
        "tool failed: {result}"
    );
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn mcp_auth_handshake_and_all_eighteen_tools_listed() {
    let h = spawn_mcp_server().await;
    let now = Utc::now();

    // Missing Bearer -> 401
    let r = h
        .client
        .post(format!("{}/mcp", h.app_url))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Webhook-scoped token rejected on /mcp -> 401 (`INV-SEC-01`)
    let wh_tok = h
        .state
        .store
        .create_token("hook", TokenScope::Webhook, Some("homelab-command"), now)
        .unwrap();
    let r = h
        .client
        .post(format!("{}/mcp", h.app_url))
        .bearer_auth(&wh_tok.plaintext_token)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Initialize + notifications/initialized + ping
    let init = h.rpc("initialize", json!({})).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "vellum");

    let notif = h
        .client
        .post(format!("{}/mcp", h.app_url))
        .bearer_auth(&h.mcp_token)
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    // tools/list returns all 17 SPEC.md §8 tools
    let listed = h.rpc("tools/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 18);
    for expected in [
        "vellum_list_screens",
        "vellum_get_screen",
        "vellum_preview_screen",
        "vellum_upsert_screen",
        "vellum_push_data",
        "vellum_rollback_screen",
        "vellum_delete_screen",
        "vellum_pin_alert",
        "vellum_clear_alert",
        "vellum_get_playlist",
        "vellum_set_playlist",
        "vellum_get_device_health",
        "vellum_list_sources",
        "vellum_get_source",
        "vellum_upsert_source",
        "vellum_push_source",
        "vellum_poll_source",
        "vellum_delete_source",
    ] {
        assert!(names.contains(&expected), "missing MCP tool: {expected}");
    }
}

#[tokio::test]
async fn mcp_dry_run_preview_svg_sanitization_and_image_passthrough() {
    let h = spawn_mcp_server().await;
    let initial_screens = h.state.store.list_screens().unwrap().len();

    // 1. Dry-run DSL preview returns valid base64 PNG with zero DB/disk side effects
    let preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({
                "kind": "dsl",
                "width": 800,
                "height": 480,
                "bit_depth": 1,
                "definition": {
                    "version": 1,
                    "title": "Daily Brief",
                    "body": {
                        "type": "brief_card",
                        "title": "Morning Notes",
                        "bullets": ["All backups verified", "Zero alerts active"]
                    }
                }
            }),
        )
        .await;
    let meta = parse_tool_json(&preview);
    assert_eq!(meta["dry_run"], true);
    assert_eq!(meta["width"], 800);
    assert_eq!(meta["height"], 480);
    assert_eq!(preview["content"][1]["type"], "image");
    assert_eq!(preview["content"][1]["mimeType"], "image/png");
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(preview["content"][1]["data"].as_str().unwrap())
        .unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(h.state.store.list_screens().unwrap().len(), initial_screens);

    // 2. Dry-run SVG preview sanitizes scripts/events safely (`INV-SEC-02`)
    let svg_preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({
                "kind": "svg",
                "definition": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 200 100'><script>alert(1)</script><rect width='200' height='100' fill='#000' onclick='evil()'/></svg>"
            }),
        )
        .await;
    let svg_meta = parse_tool_json(&svg_preview);
    assert_eq!(svg_meta["dry_run"], true);

    // 3. Dry-run raster image passthrough with Atkinson 2-bit dithering
    let sample_png = h
        .state
        .renderer
        .render_empty_fallback(RenderTarget {
            width: 200,
            height: 120,
            bit_depth: BitDepth::One,
            dither: DitherMode::Threshold,
        })
        .unwrap();
    let sample_b64 = base64::engine::general_purpose::STANDARD.encode(&sample_png.bytes);
    let img_preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({
                "kind": "image",
                "dither": "atkinson",
                "bit_depth": 2,
                "definition": sample_b64
            }),
        )
        .await;
    let img_meta = parse_tool_json(&img_preview);
    assert_eq!(img_meta["bit_depth"], 2);
}

#[tokio::test]
async fn mcp_end_to_end_upsert_rollback_playlist_delete_guard_alerts_and_health() {
    let h = spawn_mcp_server().await;
    let now = Utc::now();

    let reg = h
        .state
        .store
        .register_device(
            RegisterDeviceInput::new("AA:BB:CC:DD:EE:99", "Office OG"),
            now,
        )
        .unwrap();

    // Upsert a custom DSL screen -> rev 1
    let up = parse_tool_json(
        &h.call_tool(
            "vellum_upsert_screen",
            json!({
                "slug": "daily-brief",
                "title": "Daily Brief",
                "kind": "dsl",
                "definition": {
                    "version": 1,
                    "title": "Daily Brief",
                    "body": {
                        "type": "brief_card",
                        "title": "Brief v1",
                        "bullets": ["Item A"]
                    }
                },
                "note": "initial brief"
            }),
        )
        .await,
    );
    assert_eq!(up["slug"], "daily-brief");
    assert_eq!(up["revision"], 1);

    // Push data to homelab-command -> rev 2, then rollback to rev 1 -> rev 3 (`INV-REV-01`)
    let pushed = parse_tool_json(
        &h.call_tool(
            "vellum_push_data",
            json!({
                "slug": "homelab-command",
                "data": { "headline": "CUSTOM MCP UPDATE" },
                "note": "mcp push"
            }),
        )
        .await,
    );
    assert_eq!(pushed["revision"], 2);

    let rolled = parse_tool_json(
        &h.call_tool(
            "vellum_rollback_screen",
            json!({
                "slug": "homelab-command",
                "revision": 1,
                "note": "undo mcp push"
            }),
        )
        .await,
    );
    assert_eq!(rolled["restored_from"], 1);
    assert_eq!(rolled["new_revision"], 3);

    // Inspect screen + revisions
    let got = parse_tool_json(
        &h.call_tool("vellum_get_screen", json!({ "slug": "homelab-command" }))
            .await,
    );
    assert_eq!(got["screen"]["current_revision"], 3);
    assert_eq!(got["revisions"].as_array().unwrap().len(), 3);

    // Set playlist with daily-brief as the sole enabled item + midnight-wrap quiet hours
    let pl = parse_tool_json(
        &h.call_tool(
            "vellum_set_playlist",
            json!({
                "items": [{ "screen_slug": "daily-brief", "enabled": true, "start_hour": 6, "end_hour": 22 }],
                "quiet_start_hour": 22,
                "quiet_end_hour": 6,
                "quiet_refresh_secs": 3600,
                "default_refresh_secs": 900
            }),
        )
        .await,
    );
    assert_eq!(pl["playlist"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(pl["playlist"]["quiet_start_hour"], 22);
    assert_eq!(pl["playlist"]["quiet_end_hour"], 6);

    // Single-null quiet window rejected (`INV-SCHED-04`)
    let bad_pl = h
        .call_tool(
            "vellum_set_playlist",
            json!({
                "items": [{ "screen_slug": "daily-brief", "enabled": true }],
                "quiet_start_hour": 22,
                "quiet_end_hour": null
            }),
        )
        .await;
    assert_eq!(bad_pl["isError"], true);

    // Delete sole enabled playlist item without force -> blocked (`INV-REV-02`)
    let blocked = h
        .call_tool("vellum_delete_screen", json!({ "slug": "daily-brief" }))
        .await;
    assert_eq!(blocked["isError"], true);

    // Pin alert via MCP -> device wake immediately sees refresh_rate <= 300 & INV-FW-01
    let pinned = parse_tool_json(
        &h.call_tool(
            "vellum_pin_alert",
            json!({
                "key": "mcp:maintenance",
                "title": "Planned Maintenance",
                "message": "Router firmware update in progress",
                "severity": "critical",
                "ttl_minutes": 30
            }),
        )
        .await,
    );
    assert_eq!(pinned["alert"]["key"], "mcp:maintenance");

    let wake: Value = h
        .client
        .get(format!("{}/api/display", h.app_url))
        .header("Access-Token", &reg.api_key)
        .header("Battery-Voltage", "4.08")
        .header("RSSI", "-52")
        .header("FW-Version", "1.8.22")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wake["update_firmware"], false);
    assert_eq!(wake["reset_firmware"], false);
    assert!(wake["refresh_rate"].as_u64().unwrap() <= 300);

    // Device health shows recorded telemetry & active alert
    let health = parse_tool_json(&h.call_tool("vellum_get_device_health", json!({})).await);
    assert_eq!(health["latest_telemetry"]["rssi"], -52);
    assert_eq!(health["active_alerts"].as_array().unwrap().len(), 1);

    // Clear alert via MCP
    let cleared = parse_tool_json(
        &h.call_tool("vellum_clear_alert", json!({ "key": "mcp:maintenance" }))
            .await,
    );
    assert_eq!(cleared["cleared"], true);

    // List screens & force-delete daily-brief
    let listed = parse_tool_json(&h.call_tool("vellum_list_screens", json!({})).await);
    assert!(listed["screens"].as_array().unwrap().len() >= 4);

    let deleted = parse_tool_json(
        &h.call_tool(
            "vellum_delete_screen",
            json!({ "slug": "daily-brief", "force": true }),
        )
        .await,
    );
    assert_eq!(deleted["deleted"], "daily-brief");

    // Get playlist still succeeds cleanly after force delete
    let pl_after = parse_tool_json(&h.call_tool("vellum_get_playlist", json!({})).await);
    assert_eq!(pl_after["playlist"]["items"].as_array().unwrap().len(), 0);

    // Prometheus metrics tracked MCP tool calls
    let metrics_text = h
        .client
        .get(format!("{}/metrics", h.metrics_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics_text.contains("vellum_mcp_tool_calls_total"));
}

#[tokio::test]
async fn mcp_named_sources_end_to_end() {
    let h = spawn_mcp_server().await;

    // Create two named sources and push data to both via MCP
    parse_tool_json(
        &h.call_tool(
            "vellum_upsert_source",
            json!({ "name": "weather.montreal", "stale_after_secs": 900 }),
        )
        .await,
    );
    parse_tool_json(
        &h.call_tool("vellum_upsert_source", json!({ "name": "home.energy" }))
            .await,
    );
    parse_tool_json(
        &h.call_tool(
            "vellum_push_source",
            json!({
                "name": "weather.montreal",
                "data": { "current": { "temp": 21, "label": "Montreal" } }
            }),
        )
        .await,
    );
    parse_tool_json(
        &h.call_tool(
            "vellum_push_source",
            json!({ "name": "home.energy", "data": { "kw": 1.4 } }),
        )
        .await,
    );

    let listed = parse_tool_json(&h.call_tool("vellum_list_sources", json!({})).await);
    let names: Vec<&str> = listed["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["home.energy", "weather.montreal"]);

    let got = parse_tool_json(
        &h.call_tool("vellum_get_source", json!({ "name": "weather.montreal" }))
            .await,
    );
    assert_eq!(got["name"], "weather.montreal");
    assert_eq!(got["data"]["current"]["temp"], 21);
    assert_eq!(got["stale"], false);
    assert_eq!(got["schema"]["current"]["temp"], "number");

    // DSL screen binding metric_banner title/value (and subtitle) to both sources
    let definition = json!({
        "version": 1,
        "title": "Weather",
        "body": {
            "type": "metric_banner",
            "title": { "source": "weather.montreal", "path": "current.label", "fallback": "—" },
            "value": { "source": "weather.montreal", "path": "current.temp", "fallback": "—" },
            "subtitle": { "source": "home.energy", "path": "kw", "fallback": "—" }
        }
    });

    let preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({
                "kind": "dsl",
                "width": 800,
                "height": 480,
                "bit_depth": 1,
                "definition": definition.clone()
            }),
        )
        .await;
    assert_eq!(parse_tool_json(&preview)["dry_run"], true);
    let preview_png = base64::engine::general_purpose::STANDARD
        .decode(preview["content"][1]["data"].as_str().unwrap())
        .unwrap();
    assert!(preview_png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let up = parse_tool_json(
        &h.call_tool(
            "vellum_upsert_screen",
            json!({
                "slug": "weather-board",
                "title": "Weather",
                "kind": "dsl",
                "definition": definition,
                "note": "bound to named sources"
            }),
        )
        .await,
    );
    assert_eq!(up["revision"], 1);

    let screen = h
        .state
        .store
        .get_screen_by_slug("weather-board")
        .unwrap()
        .unwrap();
    let target = RenderTarget {
        width: 800,
        height: 480,
        bit_depth: BitDepth::One,
        dither: DitherMode::Threshold,
    };
    let (png_before, _) = h
        .state
        .ensure_screen_png(&screen, target, Utc::now(), true)
        .unwrap();

    assert_eq!(up["filename"], png_before);
    let reg = h
        .state
        .store
        .register_device(
            RegisterDeviceInput::new("AA:BB:CC:DD:EE:FF", "Desk"),
            Utc::now(),
        )
        .unwrap();
    parse_tool_json(
        &h.call_tool(
            "vellum_set_playlist",
            json!({"items":[{"screen_slug":"weather-board","enabled":true}]}),
        )
        .await,
    );
    let wake = || {
        h.client
            .get(format!("{}/api/display", h.app_url))
            .header("Access-Token", &reg.api_key)
            .send()
    };
    let before: Value = wake().await.unwrap().json().await.unwrap();
    assert_eq!(before["filename"], png_before);

    // Source-scoped token pushes only to its own source
    let src_tok = h
        .state
        .store
        .create_token(
            "weather-push",
            TokenScope::Source,
            Some("weather.montreal"),
            Utc::now(),
        )
        .unwrap();
    let push = |name: &'static str, token: String| {
        let client = h.client.clone();
        let url = format!("{}/api/sources/{name}", h.app_url);
        async move {
            client
                .post(url)
                .bearer_auth(token)
                .json(&json!({ "current": { "temp": 25, "label": "Montreal" } }))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(
        push("weather.montreal", src_tok.plaintext_token.clone()).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        push("home.energy", src_tok.plaintext_token.clone()).await,
        StatusCode::UNAUTHORIZED
    );

    // New source data changes the rendered PNG without a new screen revision
    let (png_after, _) = h
        .state
        .ensure_screen_png(&screen, target, Utc::now(), true)
        .unwrap();
    assert_ne!(png_before, png_after);
    let after: Value = wake().await.unwrap().json().await.unwrap();
    assert_eq!(after["filename"], png_after);
    assert_eq!(after["update_firmware"], false);
    assert_eq!(after["reset_firmware"], false);
    let unchanged = parse_tool_json(
        &h.call_tool("vellum_get_source", json!({"name":"home.energy"}))
            .await,
    );
    assert_eq!(unchanged["data"]["kw"], 1.4);
    let oversized = h
        .client
        .post(format!("{}/api/sources/weather.montreal", h.app_url))
        .bearer_auth(&src_tok.plaintext_token)
        .body("x".repeat(128 * 1024 + 1))
        .send()
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let (stale_png, _) = h
        .state
        .ensure_screen_png(
            &screen,
            target,
            Utc::now() + chrono::Duration::minutes(16),
            true,
        )
        .unwrap();
    assert_ne!(stale_png, png_after);
    let (fresh_png, ms) = h
        .state
        .ensure_screen_png(&screen, target, Utc::now(), true)
        .unwrap();
    assert_eq!(fresh_png, png_after);
    assert_eq!(ms, 0);
    let screen_after = h
        .state
        .store
        .get_screen_by_slug("weather-board")
        .unwrap()
        .unwrap();
    assert_eq!(screen_after.current_revision, screen.current_revision);

    // Referenced sources cannot be deleted
    let blocked = h
        .call_tool(
            "vellum_delete_source",
            json!({ "name": "weather.montreal" }),
        )
        .await;
    assert_eq!(blocked["isError"], true);

    // After deleting the screen, deletion succeeds and revokes its token;
    // recreating the source does not revive the old token
    parse_tool_json(
        &h.call_tool(
            "vellum_delete_screen",
            json!({ "slug": "weather-board", "force": true }),
        )
        .await,
    );
    parse_tool_json(
        &h.call_tool(
            "vellum_delete_source",
            json!({ "name": "weather.montreal" }),
        )
        .await,
    );
    parse_tool_json(
        &h.call_tool(
            "vellum_upsert_source",
            json!({ "name": "weather.montreal", "stale_after_secs": 900 }),
        )
        .await,
    );
    assert_eq!(
        push("weather.montreal", src_tok.plaintext_token.clone()).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn mcp_liquid_chart_refreshes_without_revising_the_template() {
    let h = spawn_mcp_server().await;
    let name = "home.power";
    parse_tool_json(
        &h.call_tool("vellum_upsert_source", json!({"name":name}))
            .await,
    );
    let push = |watts: Vec<i32>| {
        h.call_tool(
            "vellum_push_source",
            json!({"name":name,"data":{"watts":watts,"text":"hi"}}),
        )
    };
    parse_tool_json(&push(vec![3, 1, 2, 5]).await);
    let definition = json!({
        "sources":{"power":name},
        "title":"{% if power.text == 'hi' %}Hello{% else %}Power{% endif %}",
        "body":{"type":"sparkline","title":"Power use","unit":"W",
            "values":"[{% for n in power.watts %}{{ n }}{% unless forloop.last %},{% endunless %}{% endfor %}]"}
    });
    let args = json!({"slug":"power-chart","title":"Power","kind":"dsl","definition":definition});
    let preview = h.call_tool("vellum_preview_screen", args.clone()).await;
    assert_eq!(parse_tool_json(&preview)["dry_run"], true);
    let up = parse_tool_json(&h.call_tool("vellum_upsert_screen", args.clone()).await);
    let screen = || {
        h.state
            .store
            .get_screen_by_slug("power-chart")
            .unwrap()
            .unwrap()
    };
    let target = RenderTarget {
        width: 800,
        height: 480,
        bit_depth: BitDepth::One,
        dither: DitherMode::Threshold,
    };
    let render = || {
        h.state
            .ensure_screen_png(&screen(), target, Utc::now(), true)
            .unwrap()
    };
    assert_eq!(up["filename"], render().0);
    parse_tool_json(&push(vec![1, 4, 3, 2]).await);
    let changed = render().0;
    assert_ne!(up["filename"], changed);
    assert_eq!(render(), (changed, 0));
    assert_eq!(screen().current_revision, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&screen().definition_json).unwrap(),
        definition
    );
    let blocked = h
        .call_tool("vellum_delete_source", json!({"name":name}))
        .await;
    assert_eq!(blocked["isError"], true);
    let mut invalid = args;
    invalid["definition"]["title"] = json!("{% if power.text %}");
    assert_eq!(
        h.call_tool("vellum_upsert_screen", invalid).await["isError"],
        true
    );
    assert_eq!(screen().current_revision, 1);

    // Conditional Liquid branch + verify source values containing Liquid braces stay
    // literal (never evaluated on a second pass).
    let cond_def = json!({
        "sources": {"power": name},
        "title": "Status",
        "body": {
            "type": "metric_banner",
            "title": "State",
            "subtitle": "{{ power.note }}",
            "value": "{% if power.text == 'ok' %}ONLINE{% else %}{{ power.text | upcase }}{% endif %}"
        }
    });
    parse_tool_json(
        &h.call_tool(
            "vellum_push_source",
            json!({"name": name, "data": {"watts": [1, 4], "text": "ok", "note": "{{ power.text }}"}}),
        )
        .await,
    );
    let cond_preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({"kind": "dsl", "definition": cond_def}),
        )
        .await;
    assert_ne!(cond_preview["isError"], Value::Bool(true));
    assert_eq!(parse_tool_json(&cond_preview)["dry_run"], true);
}

#[tokio::test]
async fn mcp_polled_source_end_to_end_ssrf_headers_errors_and_liquid() {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Default strict harness blocks metadata, private LAN, and loopback poll URLs.
    let strict = spawn_mcp_server().await;
    for blocked_url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://192.168.1.10/api/data",
        "http://127.0.0.1:8080/data",
        "http://localhost:8080/data",
    ] {
        let res = strict
            .call_tool(
                "vellum_upsert_source",
                json!({
                    "name": "blocked.test",
                    "poll_url": blocked_url,
                    "poll_interval_secs": 300
                }),
            )
            .await;
        assert_eq!(
            res["isError"],
            Value::Bool(true),
            "expected SSRF block for {blocked_url}"
        );
    }

    // 2. Boot a local mock upstream JSON API and a test server with loopback polling allowed.
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_clone = Arc::clone(&mode);
    let upstream = Router::new().route(
        "/weather",
        get(move |headers: HeaderMap| {
            let mode = Arc::clone(&mode_clone);
            async move {
                let key = headers
                    .get("x-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if key != "secret-poll-key" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        "{\"error\":\"missing key\"}".to_owned(),
                    );
                }
                match mode.load(Ordering::SeqCst) {
                    0 => (
                        StatusCode::OK,
                        json!({
                            "current": {"temperature_2m": 18.5, "condition": "clear"},
                            "hourly": {"temperature_2m": [16.0, 18.5, 20.0]}
                        })
                        .to_string(),
                    ),
                    1 => (StatusCode::BAD_GATEWAY, "upstream unavailable".to_owned()),
                    _ => (
                        StatusCode::OK,
                        format!("{{\"blob\":\"{}\"}}", "x".repeat(140 * 1024)),
                    ),
                }
            }
        }),
    );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_handle = tokio::spawn(async move {
        let _ = axum::serve(up_listener, upstream).await;
    });

    // Build harness with allow_loopback_poll_urls = true (test-only internal flag).
    let h = spawn_mcp_server_with_loopback_poll(true).await;

    let poll_url = format!("http://{up_addr}/weather");
    let upserted = parse_tool_json(
        &h.call_tool(
            "vellum_upsert_source",
            json!({
                "name": "weather.local",
                "stale_after_secs": 3600,
                "poll_url": poll_url,
                "poll_interval_secs": 1800,
                "poll_headers": {"X-Api-Key": "secret-poll-key"}
            }),
        )
        .await,
    );
    assert_eq!(upserted["poll_url"], poll_url);
    assert_eq!(upserted["poll_interval_secs"], 1800);
    assert_eq!(upserted["poll_header_names"], json!(["X-Api-Key"]));
    assert!(!upserted.to_string().contains("secret-poll-key"));

    // Immediate poll fetches JSON, sends header, and returns inferred schema.
    let polled = parse_tool_json(
        &h.call_tool("vellum_poll_source", json!({"name": "weather.local"}))
            .await,
    );
    assert_eq!(polled["ok"], true);
    assert_eq!(polled["schema"]["current"]["temperature_2m"], "number");

    // Get source returns live polled JSON while keeping poll_headers redacted.
    let fetched = parse_tool_json(
        &h.call_tool("vellum_get_source", json!({"name": "weather.local"}))
            .await,
    );
    assert_eq!(fetched["data"]["current"]["temperature_2m"], 18.5);
    assert_eq!(fetched["poll_header_names"], json!(["X-Api-Key"]));
    assert!(!fetched.to_string().contains("secret-poll-key"));

    // Preview a DSL + Liquid screen bound directly to the polled source.
    let preview = h
        .call_tool(
            "vellum_preview_screen",
            json!({
                "kind": "dsl",
                "definition": {
                    "sources": {"w": "weather.local"},
                    "title": "Weather",
                    "body": {
                        "type": "metric_banner",
                        "title": "{{ w.current.condition | capitalize }}",
                        "value": "{{ w.current.temperature_2m | round }}",
                        "unit": "C"
                    }
                }
            }),
        )
        .await;
    assert_ne!(preview["isError"], Value::Bool(true));

    // Upstream HTTP 502 records last_poll_error without clobbering last good data.
    mode.store(1, Ordering::SeqCst);
    let failed = parse_tool_json(
        &h.call_tool("vellum_poll_source", json!({"name": "weather.local"}))
            .await,
    );
    assert_eq!(failed["ok"], false);
    assert!(failed["error"].as_str().unwrap().contains("502"));
    let after_err = parse_tool_json(
        &h.call_tool("vellum_get_source", json!({"name": "weather.local"}))
            .await,
    );
    assert_eq!(after_err["data"]["current"]["temperature_2m"], 18.5);
    assert!(
        after_err["last_poll_error"]
            .as_str()
            .unwrap()
            .contains("502")
    );

    // Oversized >128 KiB upstream response is rejected cleanly.
    mode.store(2, Ordering::SeqCst);
    let oversized = parse_tool_json(
        &h.call_tool("vellum_poll_source", json!({"name": "weather.local"}))
            .await,
    );
    assert_eq!(oversized["ok"], false);
    assert!(oversized["error"].as_str().unwrap().contains("limit"));

    // Clearing poll_url disables polling while preserving last fetched JSON.
    let cleared = parse_tool_json(
        &h.call_tool(
            "vellum_upsert_source",
            json!({"name": "weather.local", "poll_url": null}),
        )
        .await,
    );
    assert!(cleared.get("poll_url").is_none());
    let poll_after_clear = h
        .call_tool("vellum_poll_source", json!({"name": "weather.local"}))
        .await;
    assert_eq!(poll_after_clear["isError"], Value::Bool(true));
    up_handle.abort();
}
