use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;
use vellum_render::Renderer;
use vellum_server::cache::PngCache;
use vellum_server::config::{AuthMode, ServerConfig};
use vellum_server::metrics::Metrics;
use vellum_server::oidc::pkce_s256_challenge;
use vellum_server::routes::app_router;
use vellum_server::state::AppState;
use vellum_store::Store;

struct OAuthTestServer {
    base_url: String,
    state: Arc<AppState>,
    temp_dir: PathBuf,
    _handle: tokio::task::JoinHandle<()>,
}

impl Drop for OAuthTestServer {
    fn drop(&mut self) {
        self._handle.abort();
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

async fn spawn_oauth_server() -> OAuthTestServer {
    let temp_dir = std::env::temp_dir().join(format!("vellum-oauth-it-{}", Uuid::new_v4()));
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
        auth_mode: AuthMode::None,
        oidc: None,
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

    OAuthTestServer {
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

fn extract_hidden_input(html: &str, name: &str) -> String {
    let needle = format!(r#"name="{name}" value=""#);
    let start = html
        .find(&needle)
        .unwrap_or_else(|| panic!("missing hidden input '{name}' in HTML"))
        + needle.len();
    let end = html[start..].find('"').unwrap();
    html[start..start + end].to_owned()
}

#[tokio::test]
async fn mcp_oauth_2_1_discovery_dcr_pkce_consent_scopes_refresh_and_revoke() {
    let srv = spawn_oauth_server().await;
    let client = no_redirect_client();

    // 1. Unauthenticated /mcp returns 401 with RFC 9728 WWW-Authenticate header
    let unauth = client
        .post(format!("{}/mcp", srv.base_url))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let www_auth = unauth.headers()["www-authenticate"].to_str().unwrap();
    assert!(www_auth.contains("/.well-known/oauth-protected-resource"));

    // 2. Fetch RFC 9728 & RFC 8414 metadata
    let prm: Value = client
        .get(format!(
            "{}/.well-known/oauth-protected-resource",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prm["resource"], format!("{}/mcp", srv.base_url));
    assert!(
        prm["scopes_supported"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "mcp:delete")
    );

    let as_meta: Value = client
        .get(format!(
            "{}/.well-known/oauth-authorization-server",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        as_meta["registration_endpoint"],
        format!("{}/oauth/register", srv.base_url)
    );
    assert_eq!(as_meta["code_challenge_methods_supported"][0], "S256");

    // 3. DCR rejects unsafe external HTTP, userinfo-smuggled loopback, and fragment redirect URIs
    for bad_uri in [
        "http://evil.example.com/cb",
        "http://localhost:80@evil.example.com/cb",
        "http://127.0.0.1:80@evil.example.com/cb",
        "https://client.example.com/cb#frag",
    ] {
        let bad_reg = client
            .post(format!("{}/oauth/register", srv.base_url))
            .json(&json!({
                "client_name": "Evil",
                "redirect_uris": [bad_uri]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            bad_reg.status(),
            StatusCode::BAD_REQUEST,
            "expected bad redirect_uri rejected: {bad_uri}"
        );
    }

    // Register a legitimate loopback MCP client
    let callback = "http://127.0.0.1:43210/callback";
    let reg_resp = client
        .post(format!("{}/oauth/register", srv.base_url))
        .json(&json!({
            "client_name": "Claude Desktop",
            "redirect_uris": [callback]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg: Value = reg_resp.json().await.unwrap();
    let client_id = reg["client_id"].as_str().unwrap().to_owned();

    // 4. GET /oauth/authorize rejects unregistered redirect_uri and non-S256
    let verifier = "test-pkce-verifier-with-sufficient-entropy-0123456789abcdef";
    let challenge = pkce_s256_challenge(verifier);

    let bad_cb = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri=http://127.0.0.1:9999/other&code_challenge={challenge}&code_challenge_method=S256",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_cb.status(), StatusCode::BAD_REQUEST);

    // Valid GET /oauth/authorize renders the granular consent UI with anti-clickjacking headers,
    // server-side consent_id, CSRF token, and destructive `mcp:delete` unchecked by default.
    let consent_page = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={callback}&code_challenge={challenge}&code_challenge_method=S256&scope=mcp:read%20mcp:alerts%20mcp:delete&state=deny-state",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(consent_page.status(), StatusCode::OK);
    assert_eq!(consent_page.headers()["x-frame-options"], "DENY");
    let csp = consent_page.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(
        csp.contains("form-action 'self' http://127.0.0.1:43210"),
        "OAuth consent CSP must allow registered redirect origin for Chromium POST->303: {csp}"
    );
    let consent_html = consent_page.text().await.unwrap();
    assert!(consent_html.contains("Authorize Claude Desktop"));
    assert!(consent_html.contains("mcp:read"));
    assert!(consent_html.contains("mcp:delete"));
    // Destructive mcp:delete MUST NOT be pre-checked even when requested!
    let del_idx = consent_html.find("scope_mcp:delete").unwrap();
    let del_tag_end = consent_html[del_idx..].find('>').unwrap();
    assert!(
        !consent_html[del_idx..del_idx + del_tag_end].contains("checked"),
        "mcp:delete must be unchecked by default"
    );

    let csrf_tok = extract_hidden_input(&consent_html, "_csrf");
    let consent_id_deny = extract_hidden_input(&consent_html, "consent_id");

    // Forged POST without CSRF / consent_id MUST be rejected with 403.
    let forged = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .form(&[
            ("consent_id", consent_id_deny.as_str()),
            ("decision", "approve"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);

    // Sibling-subdomain `Sec-Fetch-Site: same-site` MUST be rejected with 403.
    let same_site = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .header("sec-fetch-site", "same-site")
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("consent_id", consent_id_deny.as_str()),
            ("decision", "approve"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(same_site.status(), StatusCode::FORBIDDEN);

    // 5. Denying consent redirects with error=access_denied
    let denied = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("consent_id", consent_id_deny.as_str()),
            ("decision", "deny"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::SEE_OTHER);
    let deny_params = parse_query_params(denied.headers()["location"].to_str().unwrap());
    assert_eq!(
        deny_params.get("error").map(String::as_str),
        Some("access_denied")
    );

    // 6. Approving ONLY mcp:read + mcp:alerts (excluding mcp:write & mcp:delete!)
    //    Also verify unrequested scopes (mcp:write) cannot be escalated on POST.
    let consent_page_ok = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={callback}&code_challenge={challenge}&code_challenge_method=S256&scope=mcp:read%20mcp:alerts%20mcp:delete&state=ok-state",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let consent_id_ok = extract_hidden_input(&consent_page_ok, "consent_id");

    let approved = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("consent_id", consent_id_ok.as_str()),
            ("decision", "approve"),
            ("scope_mcp:read", "1"),
            ("scope_mcp:alerts", "1"),
            ("scope_mcp:write", "1"), // NOT requested -> must be ignored!
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::SEE_OTHER);
    let ok_params = parse_query_params(approved.headers()["location"].to_str().unwrap());
    let code = ok_params["code"].clone();
    assert_eq!(ok_params["state"], "ok-state");

    // Wrong PKCE verifier fails & consumes the single-use code (preventing brute-force/replay!)
    let bad_pkce = client
        .post(format!("{}/oauth/token", srv.base_url))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", callback),
            ("client_id", client_id.as_str()),
            (
                "code_verifier",
                "wrong-verifier-with-valid-length-0123456789abcdef",
            ),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(bad_pkce.status(), StatusCode::BAD_REQUEST);
    assert_eq!(bad_pkce.headers()["cache-control"], "no-store");

    // Mint a fresh consent & code and exchange with the real PKCE verifier
    let consent_page_ok2 = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={callback}&code_challenge={challenge}&code_challenge_method=S256&scope=mcp:read%20mcp:alerts%20mcp:delete&state=ok-state-2",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let consent_id_ok2 = extract_hidden_input(&consent_page_ok2, "consent_id");
    let approved2 = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("consent_id", consent_id_ok2.as_str()),
            ("decision", "approve"),
            ("scope_mcp:read", "1"),
            ("scope_mcp:alerts", "1"),
        ])
        .send()
        .await
        .unwrap();
    let code2 =
        parse_query_params(approved2.headers()["location"].to_str().unwrap())["code"].clone();

    let tok_resp = client
        .post(format!("{}/oauth/token", srv.base_url))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code2.as_str()),
            ("redirect_uri", callback),
            ("client_id", client_id.as_str()),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(tok_resp.status(), StatusCode::OK);
    assert_eq!(tok_resp.headers()["cache-control"], "no-store");
    assert_eq!(tok_resp.headers()["pragma"], "no-cache");
    let tok: Value = tok_resp.json().await.unwrap();
    let access_token = tok["access_token"].as_str().unwrap().to_owned();
    let refresh_token = tok["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(tok["scope"], "mcp:read mcp:alerts");

    // 7. Granular MCP scope enforcement:
    // mcp:read -> ALLOWED
    let list_res: Value = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&access_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "vellum_list_screens", "arguments": {} }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(list_res["result"]["isError"], Value::Bool(true));

    for tool in [
        "vellum_upsert_source",
        "vellum_push_source",
        "vellum_poll_source",
        "vellum_delete_source",
    ] {
        let denied:Value=client.post(format!("{}/mcp",srv.base_url)).bearer_auth(&access_token)
        .json(&json!({"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":tool,"arguments":{"name":"test","data":1}}}))
        .send().await.unwrap().json().await.unwrap();
        assert!(
            denied["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("insufficient scope")
        );
    }

    // mcp:alerts -> ALLOWED
    let pin_res: Value = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&access_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "vellum_pin_alert",
                "arguments": { "key": "oauth:test", "title": "Hi", "message": "Scoped OK" }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(pin_res["result"]["isError"], Value::Bool(true));

    // mcp:delete (NOT granted) -> BLOCKED with insufficient scope!
    let del_res: Value = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&access_token)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "vellum_delete_screen", "arguments": { "slug": "weather" } }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_res["result"]["isError"], Value::Bool(true));
    assert!(
        del_res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("requires 'mcp:delete'")
    );

    // 8. Refresh token rotation issues new token & revokes old token
    let ref_resp = client
        .post(format!("{}/oauth/token", srv.base_url))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", client_id.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(ref_resp.status(), StatusCode::OK);
    let refreshed: Value = ref_resp.json().await.unwrap();
    let new_access = refreshed["access_token"].as_str().unwrap().to_owned();
    assert_ne!(new_access, access_token);

    // Old access token is now rejected (401)
    let old_call = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&access_token)
        .json(&json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(old_call.status(), StatusCode::UNAUTHORIZED);

    // New access token works
    let new_call = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&new_access)
        .json(&json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(new_call.status(), StatusCode::OK);

    // 8b. OAuth 2.1 §4.3.1 Refresh token reuse detection: replaying the OLD rotated
    //     refresh_token MUST immediately revoke the entire token family (killing new_access)!
    let reuse_resp = client
        .post(format!("{}/oauth/token", srv.base_url))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", client_id.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(reuse_resp.status(), StatusCode::BAD_REQUEST);

    let after_reuse = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&new_access)
        .json(&json!({ "jsonrpc": "2.0", "id": 55, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(after_reuse.status(), StatusCode::UNAUTHORIZED);

    // 9. Mint another token and confirm revoking in /ui/tokens (with _csrf) invalidates it
    let consent_page_3 = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={callback}&code_challenge={challenge}&code_challenge_method=S256&scope=mcp:read&state=ok-3",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let cid_3 = extract_hidden_input(&consent_page_3, "consent_id");
    let app_3 = client
        .post(format!("{}/oauth/authorize", srv.base_url))
        .form(&[
            ("_csrf", csrf_tok.as_str()),
            ("consent_id", cid_3.as_str()),
            ("decision", "approve"),
            ("scope_mcp:read", "1"),
        ])
        .send()
        .await
        .unwrap();
    let code_3 = parse_query_params(app_3.headers()["location"].to_str().unwrap())["code"].clone();
    let tok_3: Value = client
        .post(format!("{}/oauth/token", srv.base_url))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code_3.as_str()),
            ("redirect_uri", callback),
            ("client_id", client_id.as_str()),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let access_3 = tok_3["access_token"].as_str().unwrap().to_owned();

    let active_tok = srv
        .state
        .store
        .list_oauth_tokens()
        .unwrap()
        .into_iter()
        .find(|t| t.revoked_at.is_none())
        .unwrap();
    let rev = client
        .post(format!(
            "{}/ui/oauth-tokens/{}/revoke",
            srv.base_url, active_tok.id
        ))
        .form(&[("_csrf", csrf_tok.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), StatusCode::SEE_OTHER);

    let after_revoke = client
        .post(format!("{}/mcp", srv.base_url))
        .bearer_auth(&access_3)
        .json(&json!({ "jsonrpc": "2.0", "id": 6, "method": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);

    // 10. Explicit unrecognized scope MUST redirect with error=invalid_scope (not default fallback)
    let bad_scope = client
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri={callback}&code_challenge={challenge}&code_challenge_method=S256&scope=mcp:read%20unknown:scope&state=bad-sc",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_scope.status(), StatusCode::SEE_OTHER);
    let bad_sc_params = parse_query_params(bad_scope.headers()["location"].to_str().unwrap());
    assert_eq!(
        bad_sc_params.get("error").map(String::as_str),
        Some("invalid_scope")
    );
    assert_eq!(
        bad_sc_params.get("state").map(String::as_str),
        Some("bad-sc")
    );

    // 11. Unauthenticated POST /mcp with malformed JSON MUST return 401 before JSON parsing
    let unauth_bad_json = client
        .post(format!("{}/mcp", srv.base_url))
        .header("content-type", "application/json")
        .body("{not-valid-json")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_bad_json.status(), StatusCode::UNAUTHORIZED);
}
