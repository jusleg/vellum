use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Form, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use rsa::RsaPrivateKey;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;
use vellum_render::Renderer;
use vellum_server::cache::PngCache;
use vellum_server::config::{AuthMode, OidcConfig, ServerConfig};
use vellum_server::metrics::Metrics;
use vellum_server::oidc::pkce_s256_challenge;
use vellum_server::routes::app_router;
use vellum_server::state::AppState;
use vellum_store::Store;

struct MockCode {
    nonce: String,
    code_challenge: String,
    groups: Vec<String>,
    override_nonce: Option<String>,
}

struct MockIdpState {
    issuer: String,
    kid: String,
    n_b64: String,
    e_b64: String,
    priv_pem: String,
    codes: Mutex<HashMap<String, MockCode>>,
    next_groups: Mutex<Vec<String>>,
    next_bad_nonce: Mutex<Option<String>>,
}

async fn spawn_mock_idp() -> (String, Arc<MockIdpState>, tokio::task::JoinHandle<()>) {
    let mut rng = rand::rng();
    // rsa 0.9 uses rand_core 0.6; generate deterministic-free key via rsa::rand_core::OsRng
    let _ = &mut rng;
    let priv_key = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
    let n_b64 = URL_SAFE_NO_PAD.encode(priv_key.n().to_bytes_be());
    let e_b64 = URL_SAFE_NO_PAD.encode(priv_key.e().to_bytes_be());
    let priv_pem = priv_key
        .to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
        .unwrap()
        .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let issuer = format!("http://{addr}");

    let state = Arc::new(MockIdpState {
        issuer: issuer.clone(),
        kid: "test-key-1".to_owned(),
        n_b64,
        e_b64,
        priv_pem,
        codes: Mutex::new(HashMap::new()),
        next_groups: Mutex::new(vec!["admins".to_owned()]),
        next_bad_nonce: Mutex::new(None),
    });

    let app = Router::new()
        .route("/.well-known/openid-configuration", get(idp_discovery))
        .route("/jwks.json", get(idp_jwks))
        .route("/token", post(idp_token))
        .with_state(Arc::clone(&state));

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (issuer, state, handle)
}

async fn idp_discovery(State(s): State<Arc<MockIdpState>>) -> Json<Value> {
    Json(json!({
        "issuer": s.issuer,
        "authorization_endpoint": format!("{}/authorize", s.issuer),
        "token_endpoint": format!("{}/token", s.issuer),
        "jwks_uri": format!("{}/jwks.json", s.issuer),
    }))
}

async fn idp_jwks(State(s): State<Arc<MockIdpState>>) -> Json<Value> {
    Json(json!({
        "keys": [{
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": s.kid,
            "n": s.n_b64,
            "e": s.e_b64
        }]
    }))
}

async fn idp_token(
    State(s): State<Arc<MockIdpState>>,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let Some(code) = form.get("code") else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing_code" })),
        );
    };
    let Some(verifier) = form.get("code_verifier") else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing_verifier" })),
        );
    };
    let Some(client_id) = form.get("client_id") else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing_client_id" })),
        );
    };

    let entry = s.codes.lock().unwrap().remove(code);
    let Some(entry) = entry else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant" })),
        );
    };

    // Enforce PKCE S256 on the IdP side too!
    if pkce_s256_challenge(verifier) != entry.code_challenge {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_pkce_verifier" })),
        );
    }

    let now = Utc::now().timestamp();
    let nonce = entry.override_nonce.unwrap_or(entry.nonce);
    let claims = json!({
        "iss": s.issuer,
        "sub": "user-42",
        "aud": client_id,
        "exp": now + 300,
        "iat": now,
        "nonce": nonce,
        "email": "admin@example.com",
        "name": "Alex Admin",
        "groups": entry.groups,
    });

    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(s.kid.clone());
    let key = EncodingKey::from_rsa_pem(s.priv_pem.as_bytes()).unwrap();
    let id_token = encode(&header, &claims, &key).unwrap();

    (
        StatusCode::OK,
        Json(json!({
            "access_token": "mock-access-token",
            "token_type": "Bearer",
            "id_token": id_token
        })),
    )
}

struct UiTestServer {
    base_url: String,
    state: Arc<AppState>,
    temp_dir: PathBuf,
    _handle: tokio::task::JoinHandle<()>,
}

impl Drop for UiTestServer {
    fn drop(&mut self) {
        self._handle.abort();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_ui_server(auth_mode: AuthMode, oidc: Option<OidcConfig>) -> UiTestServer {
    let temp_dir = std::env::temp_dir().join(format!("vellum-ui-it-{}", Uuid::new_v4()));
    let screens_dir = temp_dir.join("screens");
    std::fs::create_dir_all(&screens_dir).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let config = ServerConfig {
        bind_addr: addr,
        metrics_bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_base_url: base_url.clone(),
        device_base_url: base_url.clone(),
        data_dir: temp_dir.clone(),
        timezone: "UTC".to_owned(),
        allow_device_setup: false,
        allow_private_poll_urls: false,
        allow_loopback_poll_urls: false,
        low_battery_volts: 3.45,
        critical_battery_volts: 3.30,
        auth_mode,
        oidc,
    };

    let store = Store::open_in_memory().unwrap();
    let cache = PngCache::new(&screens_dir).unwrap();
    let renderer = Renderer::new();
    let metrics = Arc::new(Metrics::new());
    let state = Arc::new(AppState::new(config, store, renderer, cache, metrics));
    state.seed_default_screens_if_empty(Utc::now()).unwrap();

    let app = app_router(Arc::clone(&state));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    UiTestServer {
        base_url,
        state,
        temp_dir,
        _handle: handle,
    }
}

fn no_redirect_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn parse_query_params(location: &str) -> HashMap<String, String> {
    let url = reqwest::Url::parse(location).unwrap();
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn extract_csrf(html: &str) -> String {
    let needle = r#"name="_csrf" value=""#;
    let start = html.find(needle).expect("missing _csrf hidden input") + needle.len();
    let end = html[start..].find('"').unwrap();
    html[start..start + end].to_owned()
}

#[tokio::test]
async fn oidc_pkce_s256_full_flow_replay_nonce_group_enforcement_and_logout() {
    let (issuer, idp, idp_handle) = spawn_mock_idp().await;
    let srv = spawn_ui_server(
        AuthMode::Oidc,
        Some(OidcConfig {
            issuer_url: issuer.clone(),
            client_id: "vellum-client".to_owned(),
            client_secret: Some("vellum-secret".to_owned()),
            allowed_groups: vec!["admins".to_owned()],
        }),
    )
    .await;
    let client = no_redirect_client();

    // 1. Unauthenticated GET / redirects to /auth/login
    let r = client
        .get(format!("{}/", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    assert!(
        r.headers()["location"]
            .to_str()
            .unwrap()
            .starts_with("/auth/login")
    );

    // Unauthenticated POST mutation rejected with 401
    let r = client
        .post(format!("{}/ui/tokens", srv.base_url))
        .form(&[("name", "x"), ("scope", "mcp")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 2. GET /auth/login redirects to IdP with PKCE S256 + state + nonce + Login-CSRF binding cookie
    let r = client
        .get(format!("{}/auth/login", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let login_binding_cookie = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|s| s.starts_with("vellum_oidc_login="))
        .expect("missing vellum_oidc_login binding cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let auth_loc = r.headers()["location"].to_str().unwrap().to_owned();
    let params = parse_query_params(&auth_loc);
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    let state_param = params["state"].clone();
    let nonce_param = params["nonce"].clone();
    let challenge = params["code_challenge"].clone();

    // Mint auth code at mock IdP
    let code = "auth-code-ok".to_owned();
    idp.codes.lock().unwrap().insert(
        code.clone(),
        MockCode {
            nonce: nonce_param,
            code_challenge: challenge,
            groups: idp.next_groups.lock().unwrap().clone(),
            override_nonce: idp.next_bad_nonce.lock().unwrap().clone(),
        },
    );

    // 2b. Callback WITHOUT the browser-bound login cookie MUST be rejected (Login CSRF defense)
    let login_csrf = client
        .get(format!(
            "{}/auth/callback?code={code}&state={state_param}",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(login_csrf.status(), StatusCode::FORBIDDEN);

    // 3. Callback with matching login binding cookie exchanges code + PKCE verifier, validates
    //    RS256 ID token + groups, sets session cookie, and clears binding cookie
    let cb = client
        .get(format!(
            "{}/auth/callback?code={code}&state={state_param}",
            srv.base_url
        ))
        .header("cookie", &login_binding_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cb.status(), StatusCode::FOUND);
    let set_cookie = cb
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|s| s.starts_with("vellum_session="))
        .expect("missing vellum_session set-cookie")
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

    // 4. Replay of the same state MUST be rejected with 403 (`INV-SEC-03`)
    let replay = client
        .get(format!(
            "{}/auth/callback?code={code}&state={state_param}",
            srv.base_url
        ))
        .header("cookie", &login_binding_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);

    // 5. Authenticated GET / returns 200 with Cache-Control: no-store, tightened CSP, and admin's name
    let dash = client
        .get(format!("{}/", srv.base_url))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(dash.status(), StatusCode::OK);
    assert_eq!(dash.headers()["cache-control"], "no-store");
    let csp = dash.headers()["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("object-src 'none'"));
    assert!(csp.contains("base-uri 'none'"));
    assert!(csp.contains("form-action 'self'"));
    let html = dash.text().await.unwrap();
    assert!(html.contains("Alex Admin"));
    assert!(!html.contains("VELLUM_AUTH_MODE=none"));
    let csrf_tok = extract_csrf(&html);

    // Cross-site, same-site subdomain, and missing-CSRF POSTs all blocked with 403
    let csrf = client
        .post(format!("{}/ui/alerts", srv.base_url))
        .header("cookie", &cookie_pair)
        .header("sec-fetch-site", "cross-site")
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("key", "x"),
            ("title", "x"),
            ("message", "x"),
            ("severity", "warn"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(csrf.status(), StatusCode::FORBIDDEN);

    let same_site_csrf = client
        .post(format!("{}/ui/alerts", srv.base_url))
        .header("cookie", &cookie_pair)
        .header("sec-fetch-site", "same-site")
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("key", "x"),
            ("title", "x"),
            ("message", "x"),
            ("severity", "warn"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(same_site_csrf.status(), StatusCode::FORBIDDEN);

    let missing_csrf = client
        .post(format!("{}/ui/alerts", srv.base_url))
        .header("cookie", &cookie_pair)
        .form(&[
            ("key", "x"),
            ("title", "x"),
            ("message", "x"),
            ("severity", "warn"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    // 6. Logout without CSRF rejected; logout with valid CSRF revokes session -> GET / redirects
    let bad_out = client
        .post(format!("{}/auth/logout", srv.base_url))
        .header("cookie", &cookie_pair)
        .form(&[("_csrf", "wrong")])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_out.status(), StatusCode::FORBIDDEN);

    let out = client
        .post(format!("{}/auth/logout", srv.base_url))
        .header("cookie", &cookie_pair)
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), StatusCode::FOUND);
    let after_out = client
        .get(format!("{}/", srv.base_url))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(after_out.status(), StatusCode::SEE_OTHER);

    // 7. Nonce mismatch rejected with 403 (`INV-SEC-03`)
    let r2 = client
        .get(format!("{}/auth/login", srv.base_url))
        .send()
        .await
        .unwrap();
    let bind2 = r2
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|s| s.starts_with("vellum_oidc_login="))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let p2 = parse_query_params(r2.headers()["location"].to_str().unwrap());
    idp.codes.lock().unwrap().insert(
        "code-bad-nonce".to_owned(),
        MockCode {
            nonce: p2["nonce"].clone(),
            code_challenge: p2["code_challenge"].clone(),
            groups: vec!["admins".to_owned()],
            override_nonce: Some("wrong-nonce".to_owned()),
        },
    );
    let bad_nonce = client
        .get(format!(
            "{}/auth/callback?code=code-bad-nonce&state={}",
            srv.base_url, p2["state"]
        ))
        .header("cookie", &bind2)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_nonce.status(), StatusCode::FORBIDDEN);
    assert!(bad_nonce.headers().get("set-cookie").is_none());

    // 8. Disallowed OIDC group rejected with 403 and zero session issued (`INV-SEC-03`)
    let r3 = client
        .get(format!("{}/auth/login", srv.base_url))
        .send()
        .await
        .unwrap();
    let bind3 = r3
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|s| s.starts_with("vellum_oidc_login="))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let p3 = parse_query_params(r3.headers()["location"].to_str().unwrap());
    idp.codes.lock().unwrap().insert(
        "code-wrong-group".to_owned(),
        MockCode {
            nonce: p3["nonce"].clone(),
            code_challenge: p3["code_challenge"].clone(),
            groups: vec!["viewers".to_owned()],
            override_nonce: None,
        },
    );
    let bad_group = client
        .get(format!(
            "{}/auth/callback?code=code-wrong-group&state={}",
            srv.base_url, p3["state"]
        ))
        .header("cookie", &bind3)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_group.status(), StatusCode::FORBIDDEN);
    assert!(bad_group.headers().get("set-cookie").is_none());

    idp_handle.abort();
}

#[tokio::test]
async fn operational_admin_ui_dev_mode_flows_and_embedded_assets() {
    let srv = spawn_ui_server(AuthMode::None, None).await;
    let client = reqwest::Client::new();

    // Embedded static CSS + HTMX served from binary
    let css = client
        .get(format!("{}/static/style.css", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(css.status(), StatusCode::OK);
    let htmx = client
        .get(format!("{}/static/htmx.min.js", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(htmx.status(), StatusCode::OK);

    // Overview shows dev-mode banner + 3 seeded screens
    let overview = client
        .get(format!("{}/", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(overview.contains("VELLUM_AUTH_MODE=none"));
    assert!(overview.contains("Homelab Command Center"));
    assert!(overview.contains("Local Weather"));
    let csrf_tok = extract_csrf(&overview);

    // Pin alert & clear alert through UI forms
    let pinned = client
        .post(format!("{}/ui/alerts", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("key", "ui:test"),
            ("title", "UI Test Alert"),
            ("message", "Checking banner"),
            ("severity", "critical"),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(pinned.contains("UI Test Alert"));

    let cleared = client
        .post(format!("{}/ui/alerts/ui%3Atest/clear", srv.base_url))
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(cleared.contains("No active alert pins"));

    // Register device -> plaintext API key shown once
    let dev_html = client
        .post(format!("{}/ui/devices", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "Studio OG"),
            ("mac", "AA:BB:CC:DD:EE:42"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "1"),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(dev_html.contains("Studio OG"));
    assert!(dev_html.contains("Device API key"));

    // Saving playlist in UI MUST preserve MCP-configured days_mask (e.g. weekdays = 31)
    let dev = srv.state.store.list_devices().unwrap().pop().unwrap();
    let weather_screen = srv
        .state
        .store
        .get_screen_by_slug("weather")
        .unwrap()
        .unwrap();
    srv.state
        .store
        .set_playlist(
            &dev.id,
            vellum_store::SetPlaylistInput {
                items: vec![vellum_store::SetPlaylistItemInput {
                    screen_id: weather_screen.id.clone(),
                    enabled: true,
                    start_hour: Some(8),
                    end_hour: Some(18),
                    days_mask: 0b001_1111, // Mon-Fri
                }],
                quiet_window: None,
                quiet_refresh_secs: None,
                default_refresh_secs: None,
            },
            Utc::now(),
        )
        .unwrap();
    let enabled_key = format!("enabled_{}", weather_screen.id);
    let pos_key = format!("pos_{}", weather_screen.id);
    let start_key = format!("start_{}", weather_screen.id);
    let end_key = format!("end_{}", weather_screen.id);
    let _ = client
        .post(format!("{}/ui/devices/{}/playlist", srv.base_url, dev.id))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            (enabled_key.as_str(), "1"),
            (pos_key.as_str(), "0"),
            (start_key.as_str(), "8"),
            (end_key.as_str(), "18"),
            ("default_refresh_secs", "900"),
            ("quiet_refresh_secs", "3600"),
        ])
        .send()
        .await
        .unwrap();
    let pl_after = srv.state.store.get_playlist(&dev.id).unwrap();
    assert_eq!(pl_after.items[0].days_mask, 0b001_1111);

    // Create & revoke MCP token
    let tok_html = client
        .post(format!("{}/ui/tokens", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "my-agent"),
            ("scope", "mcp"),
            ("screen_slug", ""),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(tok_html.contains("New bearer token"));
    let tokens = srv.state.store.list_tokens().unwrap();
    assert_eq!(tokens.len(), 1);
    let revoke_html = client
        .post(format!(
            "{}/ui/tokens/{}/revoke",
            srv.base_url, tokens[0].id
        ))
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(revoke_html.contains("revoked"));

    srv.state
        .store
        .upsert_source("home.power", Some(60))
        .unwrap();
    let source_html = client
        .post(format!("{}/ui/tokens", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("scope", "source"),
            ("name", "power feed"),
            ("screen_slug", "home.power"),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(source_html.contains("vlm_src_"));
    let page = client
        .get(format!("{}/ui/tokens", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("home.power"));
    assert!(!page.contains("vlm_src_"));

    // Screen detail page & 1-click rollback
    let now = Utc::now();
    srv.state
        .store
        .push_screen_data(
            "homelab-command",
            r#"{"headline":"SECOND REV"}"#,
            vellum_core::types::RevisionAuthor::Mcp,
            Some("rev 2".to_owned()),
            now,
        )
        .unwrap();
    let detail = client
        .get(format!("{}/ui/screens/homelab-command", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(detail.contains("Rollback to #1"));

    let rolled = client
        .post(format!(
            "{}/ui/screens/homelab-command/rollback/1",
            srv.base_url
        ))
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(rolled.contains("rev #3"));
}

#[tokio::test]
async fn device_settings_ui_switches_live_display_from_1bit_to_2bit() {
    let srv = spawn_ui_server(AuthMode::None, None).await;
    let client = reqwest::Client::new();
    let no_redir = no_redirect_client();

    // Register a 1-bit OG device and assign the homelab-command screen to its playlist
    let now = Utc::now();
    let reg = srv
        .state
        .store
        .register_device(
            vellum_store::RegisterDeviceInput::new("AA:BB:CC:DD:EE:99", "Desk OG"),
            now,
        )
        .unwrap();
    let screen = srv
        .state
        .store
        .get_screen_by_slug("homelab-command")
        .unwrap()
        .unwrap();
    srv.state
        .store
        .set_playlist(
            &reg.device.id,
            vellum_store::SetPlaylistInput {
                items: vec![vellum_store::SetPlaylistItemInput {
                    screen_id: screen.id,
                    enabled: true,
                    start_hour: None,
                    end_hour: None,
                    days_mask: vellum_core::DAYS_MASK_ALL,
                }],
                quiet_window: None,
                quiet_refresh_secs: None,
                default_refresh_secs: None,
            },
            now,
        )
        .unwrap();

    // 1. Initial /api/display wake serves a 1-bit 800x480 grayscale PNG
    let wake1: Value = client
        .get(format!("{}/api/display", srv.base_url))
        .header("Access-Token", &reg.api_key)
        .header("ID", &reg.device.mac)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename1 = wake1["filename"].as_str().unwrap().to_owned();
    let png1 = client
        .get(wake1["image_url"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&png1[0..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(png1[16..20].try_into().unwrap()), 800);
    assert_eq!(u32::from_be_bytes(png1[20..24].try_into().unwrap()), 480);
    assert_eq!(png1[24], 1, "expected 1-bit PNG before toggle");
    assert_eq!(png1[25], 0, "expected Grayscale color type");

    // 2. Missing CSRF token on settings POST is rejected with 403
    let missing_csrf = no_redir
        .post(format!(
            "{}/ui/devices/{}/settings",
            srv.base_url, reg.device.id
        ))
        .form(&[
            ("name", "Hacked"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "2"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    // 3. Valid UI form switches device from 1-bit -> 2-bit, renames it, and sets timezone
    let dev_page = client
        .get(format!("{}/ui/devices", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let csrf_tok = extract_csrf(&dev_page);
    let updated_html = client
        .post(format!(
            "{}/ui/devices/{}/settings",
            srv.base_url, reg.device.id
        ))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "Desk 4-Gray"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "2"),
            ("timezone", "America/Toronto"),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(updated_html.contains("Desk 4-Gray"));
    assert!(updated_html.contains("800×480 (2-bit)"));
    assert!(updated_html.contains("America/Toronto"));

    let updated_dev = srv
        .state
        .store
        .get_device_by_id(&reg.device.id)
        .unwrap()
        .unwrap();
    assert_eq!(updated_dev.name, "Desk 4-Gray");
    assert_eq!(updated_dev.bit_depth, vellum_core::types::BitDepth::Two);
    assert_eq!(updated_dev.timezone.as_deref(), Some("America/Toronto"));

    // 4. Next /api/display wake serves a new filename & 2-bit grayscale PNG under TRMNL's 90 KB limit
    let wake2: Value = client
        .get(format!("{}/api/display", srv.base_url))
        .header("Access-Token", &reg.api_key)
        .header("ID", &reg.device.mac)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename2 = wake2["filename"].as_str().unwrap().to_owned();
    assert_ne!(
        filename1, filename2,
        "switching 1-bit -> 2-bit must produce a new filename so TRMNL firmware repaints"
    );
    let png2 = client
        .get(wake2["image_url"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&png2[0..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(png2[16..20].try_into().unwrap()), 800);
    assert_eq!(u32::from_be_bytes(png2[20..24].try_into().unwrap()), 480);
    assert_eq!(png2[24], 2, "expected 2-bit PNG after toggle");
    assert_eq!(png2[25], 0, "expected Grayscale color type");
    assert!(
        png2.len() < 90_000,
        "2-bit 800x480 PNG ({} bytes) must fit comfortably under TRMNL's 90 KB ceiling",
        png2.len()
    );

    // 5. Invalid timezone & invalid bit depth fail without overwriting stored settings
    let bad_tz = client
        .post(format!(
            "{}/ui/devices/{}/settings",
            srv.base_url, reg.device.id
        ))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "Should Not Save"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "1"),
            ("timezone", "Invalid/Zone"),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(bad_tz.contains("invalid IANA timezone"));
    let still_dev = srv
        .state
        .store
        .get_device_by_id(&reg.device.id)
        .unwrap()
        .unwrap();
    assert_eq!(still_dev.name, "Desk 4-Gray");
    assert_eq!(still_dev.bit_depth, vellum_core::types::BitDepth::Two);

    let bad_depth = client
        .post(format!(
            "{}/ui/devices/{}/settings",
            srv.base_url, reg.device.id
        ))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "Desk 4-Gray"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "4"),
            ("timezone", ""),
        ])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(bad_depth.contains("Bit depth must be 1"));

    // 6. Blank timezone resets device back to server default (None)
    let _ = client
        .post(format!(
            "{}/ui/devices/{}/settings",
            srv.base_url, reg.device.id
        ))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("name", "Desk 4-Gray"),
            ("width", "800"),
            ("height", "480"),
            ("bit_depth", "2"),
            ("timezone", "   "),
        ])
        .send()
        .await
        .unwrap();
    let reset_dev = srv
        .state
        .store
        .get_device_by_id(&reg.device.id)
        .unwrap()
        .unwrap();
    assert_eq!(reset_dev.timezone, None);

    // 7. Delete device via /ui/devices/{id}/delete removes device and cascaded playlist
    let del_html = client
        .post(format!(
            "{}/ui/devices/{}/delete",
            srv.base_url, reg.device.id
        ))
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(del_html.contains("Deleted device"));
    assert!(
        srv.state
            .store
            .get_device_by_id(&reg.device.id)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn static_app_icons_and_favicon_are_served_with_expected_mime_types() {
    let srv = spawn_ui_server(AuthMode::None, None).await;
    let client = reqwest::Client::new();

    for path in [
        "/static/icon-light.png",
        "/static/icon-dark.png",
        "/static/apple-touch-icon.png",
    ] {
        let resp = client
            .get(format!("{}{}", srv.base_url, path))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected 200 for {path}");
        assert_eq!(
            resp.headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png"),
            "expected image/png for {path}"
        );
        let bytes = resp.bytes().await.unwrap();
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG for {path}");
    }

    let ico = client
        .get(format!("{}/favicon.ico", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(ico.status(), StatusCode::OK);
    assert_eq!(
        ico.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/x-icon")
    );
    let ico_bytes = ico.bytes().await.unwrap();
    assert_eq!(&ico_bytes[0..4], b"\x00\x00\x01\x00", "invalid ICO header");

    let html = client
        .get(format!("{}/", srv.base_url))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        html.contains(r#"href="/static/icon-light.png" media="(prefers-color-scheme: light)""#)
    );
    assert!(html.contains(r#"href="/static/icon-dark.png" media="(prefers-color-scheme: dark)""#));
    assert!(html.contains(r#"href="/static/apple-touch-icon.png""#));
}
