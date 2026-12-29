use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use askama::Template;
use axum::extract::{Form, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, PRAGMA};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq;
use vellum_core::types::McpScope;
use vellum_store::StoreError;

use crate::oidc::{
    pkce_s256_challenge, rate_limit_key, resolve_admin_session, verify_csrf_request,
};
use crate::state::AppState;

const CONSENT_TTL_MINS: i64 = 10;
const AUTH_CODE_TTL_MINS: i64 = 5;
const ACCESS_TOKEN_TTL_SECS: i64 = 3600;
const REFRESH_TOKEN_TTL_DAYS: i64 = 30;
const DCR_RATE_LIMIT_MAX: u32 = 20;
const TOKEN_RATE_LIMIT_MAX: u32 = 60;
const OAUTH_RATE_LIMIT_WINDOW: StdDuration = StdDuration::from_secs(60);

pub fn oauth_router() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(handle_protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(handle_protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(handle_auth_server_metadata),
        )
        .route("/oauth/register", post(handle_register_client))
        .route(
            "/oauth/authorize",
            get(handle_authorize_get).post(handle_authorize_post),
        )
        .route("/oauth/token", post(handle_token))
}

fn all_scope_strings() -> Vec<&'static str> {
    McpScope::ALL.iter().map(|s| s.as_str()).collect()
}

/// RFC 9728 Protected Resource Metadata for `POST /mcp`.
async fn handle_protected_resource_metadata(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let base = &state.config.public_base_url;
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": all_scope_strings(),
        "bearer_methods_supported": ["header"],
    }))
}

/// RFC 8414 OAuth 2.1 Authorization Server Metadata.
async fn handle_auth_server_metadata(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let base = &state.config.public_base_url;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": all_scope_strings(),
    }))
}

#[derive(Debug, Deserialize)]
struct RegisterClientRequest {
    #[serde(default)]
    client_name: Option<String>,
    redirect_uris: Vec<String>,
}

/// RFC 7591 Dynamic Client Registration (public PKCE `S256` MCP clients).
async fn handle_register_client(
    State(state): State<Arc<AppState>>,
    peer: crate::oidc::Peer,
    Json(req): Json<RegisterClientRequest>,
) -> Response {
    let rl_key = rate_limit_key("oauth_dcr", peer);
    if !state
        .rate_limiter
        .check(&rl_key, DCR_RATE_LIMIT_MAX, OAUTH_RATE_LIMIT_WINDOW)
    {
        return oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "temporarily_unavailable",
            "too many client registrations; try again shortly",
        );
    }

    let name = req
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("MCP Client");
    let now = Utc::now();
    match state.with_store(|store| store.register_oauth_client(name, &req.redirect_uris, now)) {
        Ok(client) => (
            StatusCode::CREATED,
            Json(json!({
                "client_id": client.client_id,
                "client_name": client.client_name,
                "redirect_uris": client.redirect_uris,
                "grant_types": client.grant_types,
                "response_types": ["code"],
                "token_endpoint_auth_method": client.token_endpoint_auth_method,
            })),
        )
            .into_response(),
        Err(StoreError::InvalidInput(msg)) => {
            oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", &msg)
        }
        Err(err) => {
            tracing::error!(error = %err, "OAuth client registration failed");
            oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "client registration failed",
            )
        }
    }
}

#[derive(Debug, Deserialize)]
struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

struct ConsentScopeView {
    code: &'static str,
    label: &'static str,
    destructive: bool,
    checked: bool,
}

#[derive(Template)]
#[template(path = "oauth_consent.html")]
struct OAuthConsentTemplate {
    page_title: String,
    active_nav: &'static str,
    auth_bypassed: bool,
    user_name: String,
    csrf_token: String,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    consent_id: String,
    client_name: String,
    redirect_uri: String,
    scopes: Vec<ConsentScopeView>,
}

async fn handle_authorize_get(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::RawQuery(raw_query): axum::extract::RawQuery,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    // 1. Validate client & PKCE S256 parameters before rendering consent.
    let (client, redirect_uri, code_challenge) = match validate_authorize_params(
        &state,
        q.response_type.as_deref(),
        q.client_id.as_deref(),
        q.redirect_uri.as_deref(),
        q.code_challenge.as_deref(),
        q.code_challenge_method.as_deref(),
    ) {
        Ok(v) => v,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };

    // 2. Require authenticated Vellum admin session (redirects through OIDC if needed).
    let Some(admin) = resolve_admin_session(&state, &headers) else {
        let next_path = match raw_query {
            Some(qs) if !qs.is_empty() => format!("/oauth/authorize?{qs}"),
            _ => "/oauth/authorize".to_owned(),
        };
        let login_url = format!("/auth/login?next={}", url_encode_component(&next_path));
        return Redirect::to(&login_url).into_response();
    };

    // 3. Parse requested scopes. Distinguish omitted scope from invalid explicit scope:
    //    - If omitted/blank: offer all scopes with `mcp:read` + `mcp:write` pre-checked.
    //    - If explicitly specified: every token MUST be a recognized `McpScope`, otherwise
    //      reject with `invalid_scope` (RFC 6749 §4.1.2.1).
    //    Destructive `mcp:delete` is ALWAYS unchecked initially so users explicitly opt in.
    let client_state = q.state.unwrap_or_default();
    let raw_scope = q.scope.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (grantable_scopes, prechecked_scopes): (Vec<McpScope>, Vec<McpScope>) =
        if let Some(raw) = raw_scope {
            let mut parsed = Vec::new();
            for token in raw.split_whitespace() {
                let Some(scope) = McpScope::parse(token) else {
                    return redirect_with_params(
                        &redirect_uri,
                        &[
                            ("error", "invalid_scope"),
                            ("error_description", "unsupported MCP scope requested"),
                            ("state", &client_state),
                        ],
                    );
                };
                if !parsed.contains(&scope) {
                    parsed.push(scope);
                }
            }
            (parsed.clone(), parsed)
        } else {
            (
                McpScope::ALL.to_vec(),
                vec![McpScope::Read, McpScope::Write],
            )
        };

    let grantable_strings: Vec<String> = grantable_scopes
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    let now = Utc::now();
    let consent_id = match state.with_store(|store| {
        store.insert_oauth_pending_consent(
            &admin.session_key,
            &client.client_id,
            &redirect_uri,
            &code_challenge,
            &client_state,
            &grantable_strings,
            now + Duration::minutes(CONSENT_TTL_MINS),
            now,
        )
    }) {
        Ok(id) => id,
        Err(err) => {
            tracing::error!(error = %err, "failed storing pending OAuth consent transaction");
            return (StatusCode::INTERNAL_SERVER_ERROR, "oauth consent error").into_response();
        }
    };

    let scopes = grantable_scopes
        .iter()
        .map(|s| ConsentScopeView {
            code: s.as_str(),
            label: s.label(),
            destructive: s.is_destructive(),
            checked: prechecked_scopes.contains(s) && !s.is_destructive(),
        })
        .collect();

    let csp = oauth_consent_csp(&redirect_uri);
    let tmpl = OAuthConsentTemplate {
        page_title: format!("Authorize {}", client.client_name),
        active_nav: "tokens",
        auth_bypassed: admin.auth_bypassed,
        user_name: admin.display_name,
        csrf_token: admin.csrf_token,
        flash_ok: None,
        flash_err: None,
        consent_id,
        client_name: client.client_name,
        redirect_uri,
        scopes,
    };

    match tmpl.render() {
        Ok(html) => {
            let mut resp = (
                StatusCode::OK,
                [(CACHE_CONTROL, "no-store"), (PRAGMA, "no-cache")],
                Html(html),
            )
                .into_response();
            if let Some(val) = csp {
                resp.headers_mut().insert(CONTENT_SECURITY_POLICY, val);
            }
            resp
        }
        Err(err) => {
            tracing::error!(error = %err, "failed rendering oauth_consent.html");
            (StatusCode::INTERNAL_SERVER_ERROR, "template render failed").into_response()
        }
    }
}

async fn handle_authorize_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let Some(admin) = resolve_admin_session(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
    };
    if let Err(resp) = verify_csrf_request(
        &state,
        &headers,
        &admin,
        fields.get("_csrf").map(String::as_str),
    ) {
        return resp;
    }

    let Some(consent_id) = fields
        .get("consent_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return (StatusCode::BAD_REQUEST, "missing consent_id").into_response();
    };

    // Atomically consume server-side consent transaction bound to this admin session.
    let now = Utc::now();
    let consent = match state.with_store(|store| {
        store.consume_oauth_pending_consent(consent_id, &admin.session_key, now)
    }) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return (
                StatusCode::FORBIDDEN,
                "invalid, expired, or already-used authorization request",
            )
                .into_response();
        }
        Err(err) => {
            tracing::error!(error = %err, "failed consuming pending OAuth consent");
            return (StatusCode::INTERNAL_SERVER_ERROR, "oauth consent error").into_response();
        }
    };

    let decision = fields.get("decision").map(String::as_str).unwrap_or("deny");
    if decision != "approve" {
        return redirect_with_params(
            &consent.redirect_uri,
            &[("error", "access_denied"), ("state", &consent.state)],
        );
    }

    // Collect ONLY scopes both checked by the user AND permitted by the server-side request.
    let granted_scopes: Vec<String> = McpScope::ALL
        .iter()
        .filter(|s| {
            let code = s.as_str();
            fields.contains_key(&format!("scope_{code}"))
                && consent
                    .requested_scopes
                    .iter()
                    .any(|allowed| allowed == code)
        })
        .map(|s| s.as_str().to_owned())
        .collect();

    if granted_scopes.is_empty() {
        return redirect_with_params(
            &consent.redirect_uri,
            &[
                ("error", "invalid_scope"),
                ("error_description", "no permissions selected"),
                ("state", &consent.state),
            ],
        );
    }

    let expires_at = now + Duration::minutes(AUTH_CODE_TTL_MINS);
    let code = match state.with_store(|store| {
        store.insert_oauth_auth_code(
            &consent.client_id,
            &admin.subject,
            &consent.redirect_uri,
            &consent.code_challenge,
            &granted_scopes,
            expires_at,
            now,
        )
    }) {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(error = %err, "failed storing OAuth authorization code");
            return (StatusCode::INTERNAL_SERVER_ERROR, "oauth error").into_response();
        }
    };

    redirect_with_params(
        &consent.redirect_uri,
        &[("code", &code), ("state", &consent.state)],
    )
}

#[derive(Debug, Deserialize)]
struct TokenRequest {
    grant_type: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    code_verifier: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
}

async fn handle_token(
    State(state): State<Arc<AppState>>,
    peer: crate::oidc::Peer,
    Form(req): Form<TokenRequest>,
) -> Response {
    let rl_key = rate_limit_key("oauth_token", peer);
    if !state
        .rate_limiter
        .check(&rl_key, TOKEN_RATE_LIMIT_MAX, OAUTH_RATE_LIMIT_WINDOW)
    {
        return oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "temporarily_unavailable",
            "too many token requests; try again shortly",
        );
    }
    let now = Utc::now();
    let access_exp = now + Duration::seconds(ACCESS_TOKEN_TTL_SECS);
    let refresh_exp = now + Duration::days(REFRESH_TOKEN_TTL_DAYS);

    match req.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(client_id), Some(redirect_uri), Some(code_verifier)) = (
                req.code.as_deref(),
                req.client_id.as_deref(),
                req.redirect_uri.as_deref(),
                req.code_verifier.as_deref(),
            ) else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "missing code, client_id, redirect_uri, or code_verifier",
                );
            };

            if !is_valid_pkce_verifier(code_verifier) {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "invalid PKCE code_verifier format (expected 43..=128 RFC 7636 chars)",
                );
            }

            // Atomic single-use auth code consumption (`BEGIN IMMEDIATE`).
            let auth_code = match state.with_store(|store| store.consume_oauth_auth_code(code, now))
            {
                Ok(Some(c)) => c,
                Ok(None) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "authorization code is invalid, expired, or already used",
                    );
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed consuming oauth auth code");
                    return oauth_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "internal error",
                    );
                }
            };

            if auth_code.client_id != client_id || auth_code.redirect_uri != redirect_uri {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "client_id or redirect_uri mismatch",
                );
            }

            // Constant-time PKCE S256 verification.
            let computed = pkce_s256_challenge(code_verifier);
            if computed.len() != auth_code.code_challenge.len()
                || !bool::from(
                    computed
                        .as_bytes()
                        .ct_eq(auth_code.code_challenge.as_bytes()),
                )
            {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "PKCE code_verifier verification failed",
                );
            }

            let client_name = state
                .with_store(|store| store.get_oauth_client(client_id))
                .ok()
                .flatten()
                .map(|c| c.client_name)
                .unwrap_or_else(|| "MCP Client".to_owned());

            match state.with_store(|store| {
                store.create_oauth_token(
                    client_id,
                    &client_name,
                    &auth_code.subject,
                    &auth_code.scopes,
                    access_exp,
                    refresh_exp,
                    now,
                )
            }) {
                Ok(created) => no_store_json(
                    StatusCode::OK,
                    json!({
                        "access_token": created.access_token,
                        "token_type": "Bearer",
                        "expires_in": ACCESS_TOKEN_TTL_SECS,
                        "refresh_token": created.refresh_token,
                        "scope": created.record.scopes.join(" "),
                    }),
                ),
                Err(err) => {
                    tracing::error!(error = %err, "failed creating oauth token");
                    oauth_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "token issuance failed",
                    )
                }
            }
        }
        "refresh_token" => {
            let (Some(refresh), Some(client_id)) =
                (req.refresh_token.as_deref(), req.client_id.as_deref())
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "missing refresh_token or client_id",
                );
            };

            match state.with_store(|store| {
                store.rotate_oauth_refresh_token(refresh, client_id, access_exp, refresh_exp, now)
            }) {
                Ok(Some(created)) => no_store_json(
                    StatusCode::OK,
                    json!({
                        "access_token": created.access_token,
                        "token_type": "Bearer",
                        "expires_in": ACCESS_TOKEN_TTL_SECS,
                        "refresh_token": created.refresh_token,
                        "scope": created.record.scopes.join(" "),
                    }),
                ),
                Ok(None) => oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "refresh token is invalid, expired, or revoked",
                ),
                Err(err) => {
                    tracing::error!(error = %err, "failed rotating refresh token");
                    oauth_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "server_error",
                        "refresh failed",
                    )
                }
            }
        }
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "expected authorization_code or refresh_token",
        ),
    }
}

fn is_valid_pkce_s256_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_valid_pkce_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn validate_authorize_params(
    state: &AppState,
    response_type: Option<&str>,
    client_id: Option<&str>,
    redirect_uri: Option<&str>,
    code_challenge: Option<&str>,
    code_challenge_method: Option<&str>,
) -> Result<(vellum_store::OAuthClient, String, String), &'static str> {
    if response_type != Some("code") {
        return Err("unsupported response_type; expected 'code'");
    }
    let Some(cid) = client_id.filter(|s| !s.trim().is_empty()) else {
        return Err("missing client_id");
    };
    let Some(ruri) = redirect_uri.filter(|s| !s.trim().is_empty()) else {
        return Err("missing redirect_uri");
    };
    let Some(challenge) = code_challenge.filter(|s| is_valid_pkce_s256_challenge(s)) else {
        return Err("missing or invalid PKCE S256 code_challenge (expected 43 base64url chars)");
    };
    if code_challenge_method != Some("S256") {
        return Err("PKCE code_challenge_method=S256 is required");
    }

    let client = state
        .with_store(|store| store.get_oauth_client(cid))
        .ok()
        .flatten()
        .ok_or("unknown OAuth client_id")?;

    if !client.redirect_uris.iter().any(|u| u == ruri) {
        return Err("redirect_uri is not registered for this client_id");
    }

    Ok((client, ruri.to_owned(), challenge.to_owned()))
}

/// Builds a strict CSP for `/oauth/authorize` that keeps `form-action` locked to `'self'`
/// plus the single validated client `redirect_uri` origin (for `http`/`https`) or scheme
/// (for native custom-scheme callbacks) so Chromium allows the `POST -> 303` OAuth redirect.
fn oauth_consent_csp(redirect_uri: &str) -> Option<HeaderValue> {
    let parsed = reqwest::Url::parse(redirect_uri).ok()?;
    let target_source = match parsed.scheme() {
        "http" | "https" => {
            let origin = parsed.origin().ascii_serialization();
            if origin == "null" {
                return None;
            }
            origin
        }
        scheme
            if !scheme.is_empty()
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) =>
        {
            format!("{scheme}:")
        }
        _ => return None,
    };
    let policy = format!(
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; form-action 'self' {target_source}; frame-ancestors 'none'"
    );
    HeaderValue::from_str(&policy).ok()
}

fn redirect_with_params(base_uri: &str, params: &[(&str, &str)]) -> Response {
    let Ok(mut url) = reqwest::Url::parse(base_uri) else {
        return (StatusCode::BAD_REQUEST, "invalid redirect_uri").into_response();
    };
    {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in params {
            if !v.is_empty() {
                pairs.append_pair(k, v);
            }
        }
    }
    let mut resp = Redirect::to(url.as_str()).into_response();
    if let Some(val) = oauth_consent_csp(base_uri) {
        resp.headers_mut().insert(CONTENT_SECURITY_POLICY, val);
    }
    resp
}

fn no_store_json(status: StatusCode, body: serde_json::Value) -> Response {
    (
        status,
        [(CACHE_CONTROL, "no-store"), (PRAGMA, "no-cache")],
        Json(body),
    )
        .into_response()
}

fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    no_store_json(
        status,
        json!({
            "error": code,
            "error_description": description,
        }),
    )
}

fn url_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
