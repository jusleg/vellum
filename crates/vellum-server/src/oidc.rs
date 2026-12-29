use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::header::{COOKIE, LOCATION, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::jwk::{JwkSet, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use rand::RngCore;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::RwLock;
use vellum_store::{constant_time_eq_hex, sha256_hex};

use crate::config::{AuthMode, OidcConfig};
use crate::state::AppState;

pub const SESSION_COOKIE_NAME: &str = "vellum_session";
pub const LOGIN_BINDING_COOKIE_NAME: &str = "vellum_oidc_login";
const PENDING_AUTH_TTL_MINS: i64 = 10;
const SESSION_TTL_DAYS: i64 = 7;
const DISCOVERY_TTL_SECS: i64 = 3600;
const JWKS_TTL_SECS: i64 = 600;
const MAX_OIDC_HTTP_BYTES: usize = 256 * 1024;
const AUTH_RATE_LIMIT_MAX: u32 = 30;
const AUTH_RATE_LIMIT_WINDOW: StdDuration = StdDuration::from_secs(60);

#[derive(Debug, Clone)]
pub struct AuthenticatedAdmin {
    pub session_key: String,
    pub csrf_token: String,
    pub subject: String,
    pub display_name: String,
    pub email: Option<String>,
    pub groups: Vec<String>,
    pub auth_bypassed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OidcDiscovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    #[serde(default)]
    pub userinfo_endpoint: Option<String>,
}

type CachedDiscovery = Option<(OidcDiscovery, DateTime<Utc>)>;
type CachedJwks = Option<(String, JwkSet, DateTime<Utc>)>;

#[derive(Clone)]
pub struct OidcRuntime {
    http: reqwest::Client,
    discovery: Arc<RwLock<CachedDiscovery>>,
    jwks: Arc<RwLock<CachedJwks>>,
}

impl Default for OidcRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl OidcRuntime {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(StdDuration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("vellum-oidc/0.1")
            .build()
            .expect("failed to build OIDC HTTP client");
        Self {
            http,
            discovery: Arc::new(RwLock::new(None)),
            jwks: Arc::new(RwLock::new(None)),
        }
    }

    pub async fn get_discovery(&self, cfg: &OidcConfig) -> anyhow::Result<OidcDiscovery> {
        let now = Utc::now();
        if let Some((cached, fetched_at)) = self.discovery.read().await.clone()
            && now - fetched_at < Duration::seconds(DISCOVERY_TTL_SECS)
        {
            return Ok(cached);
        }
        let url = format!("{}/.well-known/openid-configuration", cfg.issuer_url);
        let resp = self.http.get(&url).send().await?.error_for_status()?;
        let bytes = read_bounded_bytes(resp, MAX_OIDC_HTTP_BYTES).await?;
        let doc: OidcDiscovery = serde_json::from_slice(&bytes)?;

        // OIDC Discovery §4.3: returned issuer MUST exactly match configured issuer URL.
        if doc.issuer.trim_end_matches('/') != cfg.issuer_url.trim_end_matches('/') {
            anyhow::bail!(
                "OIDC discovery issuer '{}' does not match configured OIDC_ISSUER_URL '{}'",
                doc.issuer,
                cfg.issuer_url
            );
        }

        // Validate all discovered endpoint schemes (HTTPS required; loopback HTTP allowed
        // only when the configured issuer itself is loopback HTTP).
        let allow_loopback_http = is_loopback_http_url(&cfg.issuer_url);
        for (name, ep) in [
            (
                "authorization_endpoint",
                doc.authorization_endpoint.as_str(),
            ),
            ("token_endpoint", doc.token_endpoint.as_str()),
            ("jwks_uri", doc.jwks_uri.as_str()),
        ] {
            if !is_allowed_oidc_endpoint(ep, allow_loopback_http) {
                anyhow::bail!("disallowed OIDC {name} URL: '{ep}'");
            }
        }
        if let Some(ui_ep) = doc.userinfo_endpoint.as_deref()
            && !is_allowed_oidc_endpoint(ui_ep, allow_loopback_http)
        {
            anyhow::bail!("disallowed OIDC userinfo_endpoint URL: '{ui_ep}'");
        }

        *self.discovery.write().await = Some((doc.clone(), now));
        Ok(doc)
    }

    pub async fn get_jwks(&self, jwks_uri: &str, force_refresh: bool) -> anyhow::Result<JwkSet> {
        let now = Utc::now();
        if !force_refresh
            && let Some((cached_uri, cached_set, fetched_at)) = self.jwks.read().await.clone()
            && cached_uri == jwks_uri
            && now - fetched_at < Duration::seconds(JWKS_TTL_SECS)
        {
            return Ok(cached_set);
        }
        let resp = self.http.get(jwks_uri).send().await?.error_for_status()?;
        let bytes = read_bounded_bytes(resp, MAX_OIDC_HTTP_BYTES).await?;
        let set: JwkSet = serde_json::from_slice(&bytes)?;
        *self.jwks.write().await = Some((jwks_uri.to_owned(), set.clone(), now));
        Ok(set)
    }
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        anyhow::bail!("OIDC upstream response exceeds {max_bytes} byte limit");
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("OIDC upstream response exceeds {max_bytes} byte limit");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn oidc_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/auth/login", get(handle_login))
        .route("/auth/callback", get(handle_callback))
        .route("/auth/logout", post(handle_logout))
}

#[derive(Debug, Deserialize)]
struct LoginQuery {
    #[serde(default)]
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
}

async fn handle_login(
    State(state): State<Arc<AppState>>,
    peer: crate::oidc::Peer,
    Query(query): Query<LoginQuery>,
) -> Response {
    if state.config.auth_mode == AuthMode::None {
        return Redirect::to("/").into_response();
    }

    let rl_key = rate_limit_key("oidc_login", peer);
    if !state
        .rate_limiter
        .check(&rl_key, AUTH_RATE_LIMIT_MAX, AUTH_RATE_LIMIT_WINDOW)
    {
        return (StatusCode::TOO_MANY_REQUESTS, "too many login attempts").into_response();
    }

    let Some(oidc_cfg) = &state.config.oidc else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "OIDC is enabled (VELLUM_AUTH_MODE=oidc) but OIDC_ISSUER_URL / OIDC_CLIENT_ID are not configured.",
        )
            .into_response();
    };

    let discovery = match state.oidc.get_discovery(oidc_cfg).await {
        Ok(d) => d,
        Err(err) => {
            tracing::error!(error = %err, "OIDC discovery failed");
            return (
                StatusCode::BAD_GATEWAY,
                "failed to reach OIDC provider discovery endpoint",
            )
                .into_response();
        }
    };

    let raw_state = random_hex(32);
    let nonce = random_hex(32);
    let pkce_verifier = random_b64url(32);
    let code_challenge = pkce_s256_challenge(&pkce_verifier);

    let redirect_to = sanitize_next_path(query.next.as_deref());
    let now = Utc::now();
    let expires_at = now + Duration::minutes(PENDING_AUTH_TTL_MINS);

    if let Err(err) = state.with_store(|store| {
        store.insert_pending_auth(
            &raw_state,
            &nonce,
            &pkce_verifier,
            &redirect_to,
            expires_at,
            now,
        )
    }) {
        if matches!(err, vellum_store::StoreError::Conflict(_)) {
            return (StatusCode::TOO_MANY_REQUESTS, "login capacity reached").into_response();
        }
        tracing::error!(error = %err, "failed persisting pending OIDC auth state");
        return (StatusCode::INTERNAL_SERVER_ERROR, "auth state error").into_response();
    }

    let callback_uri = state.config.oidc_callback_url();
    let mut auth_url = match reqwest::Url::parse(&discovery.authorization_endpoint) {
        Ok(u) => u,
        Err(err) => {
            tracing::error!(error = %err, "invalid OIDC authorization_endpoint");
            return (StatusCode::BAD_GATEWAY, "invalid OIDC provider config").into_response();
        }
    };
    let scope = if oidc_cfg.allowed_groups.is_empty() {
        "openid profile email"
    } else {
        "openid profile email groups"
    };
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &oidc_cfg.client_id)
        .append_pair("redirect_uri", &callback_uri)
        .append_pair("scope", scope)
        .append_pair("state", &raw_state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256");

    let secure_attr = if state.config.cookie_secure() {
        "; Secure"
    } else {
        ""
    };
    let state_binding = sha256_hex(raw_state.as_bytes());
    let binding_cookie = format!(
        "{LOGIN_BINDING_COOKIE_NAME}={state_binding}; HttpOnly; SameSite=Lax; Path=/auth/callback; Max-Age={}{secure_attr}",
        PENDING_AUTH_TTL_MINS * 60
    );

    let mut resp = Redirect::to(auth_url.as_str()).into_response();
    if let Ok(cval) = HeaderValue::from_str(&binding_cookie) {
        resp.headers_mut().append(SET_COOKIE, cval);
    }
    resp
}

async fn handle_callback(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    if state.config.auth_mode == AuthMode::None {
        return Redirect::to("/").into_response();
    }
    let Some(oidc_cfg) = &state.config.oidc else {
        return (StatusCode::SERVICE_UNAVAILABLE, "OIDC not configured").into_response();
    };

    if let Some(err) = query.error {
        tracing::warn!(oidc_error = %err, "OIDC provider returned error");
        return (
            StatusCode::FORBIDDEN,
            format!("OIDC authentication rejected: {err}"),
        )
            .into_response();
    }

    let (Some(code), Some(raw_state)) = (query.code, query.state) else {
        return (StatusCode::BAD_REQUEST, "missing code or state parameter").into_response();
    };

    // Bind callback to the browser that initiated `/auth/login` (defeats OIDC Login CSRF).
    let expected_binding = sha256_hex(raw_state.as_bytes());
    let Some(cookie_binding) = extract_cookie(&headers, LOGIN_BINDING_COOKIE_NAME) else {
        return (
            StatusCode::FORBIDDEN,
            "missing OIDC login binding cookie; restart sign-in",
        )
            .into_response();
    };
    if !constant_time_eq_hex(&cookie_binding, &expected_binding) {
        return (
            StatusCode::FORBIDDEN,
            "OIDC login binding mismatch; restart sign-in",
        )
            .into_response();
    }

    // Single-use atomic state consumption (`INV-SEC-03` — rejects replays & expired state).
    let now = Utc::now();
    let pending = match state.with_store(|store| store.consume_pending_auth(&raw_state, now)) {
        Ok(Some(p)) => p,
        Ok(None) => {
            return (
                StatusCode::FORBIDDEN,
                "invalid, expired, or already-used OIDC state",
            )
                .into_response();
        }
        Err(err) => {
            tracing::error!(error = %err, "failed consuming pending OIDC auth");
            return (StatusCode::INTERNAL_SERVER_ERROR, "auth state error").into_response();
        }
    };

    let discovery = match state.oidc.get_discovery(oidc_cfg).await {
        Ok(d) => d,
        Err(err) => {
            tracing::error!(error = %err, "OIDC discovery failed on callback");
            return (StatusCode::BAD_GATEWAY, "OIDC discovery failed").into_response();
        }
    };

    // Exchange authorization code + PKCE code_verifier at token_endpoint.
    let callback_uri = state.config.oidc_callback_url();
    let mut form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code),
        ("redirect_uri", callback_uri),
        ("client_id", oidc_cfg.client_id.clone()),
        ("code_verifier", pending.pkce_verifier),
    ];
    if let Some(secret) = &oidc_cfg.client_secret {
        form.push(("client_secret", secret.clone()));
    }

    let token_resp: TokenEndpointResponse = match state
        .oidc
        .http
        .post(&discovery.token_endpoint)
        .form(&form)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            match read_bounded_bytes(resp, MAX_OIDC_HTTP_BYTES).await {
                Ok(bytes) => match serde_json::from_slice(&bytes) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        tracing::error!(error = %err, "failed parsing OIDC token response");
                        return (StatusCode::BAD_GATEWAY, "invalid OIDC token response")
                            .into_response();
                    }
                },
                Err(err) => {
                    tracing::error!(error = %err, "OIDC token response exceeded size limit");
                    return (StatusCode::BAD_GATEWAY, "invalid OIDC token response")
                        .into_response();
                }
            }
        }
        Ok(resp) => {
            let status = resp.status();
            tracing::warn!(status = %status, "OIDC token exchange failed");
            return (StatusCode::FORBIDDEN, "OIDC token exchange failed").into_response();
        }
        Err(err) => {
            tracing::error!(error = %err, "OIDC token request error");
            return (StatusCode::BAD_GATEWAY, "OIDC token request failed").into_response();
        }
    };

    let Some(id_token) = token_resp.id_token else {
        return (
            StatusCode::FORBIDDEN,
            "OIDC provider did not return id_token",
        )
            .into_response();
    };

    // Fetch (cached) JWKS and verify signature, asymmetric alg allowlist, iss, aud, azp, exp,
    // nbf, and nonce (`INV-SEC-03`). Refresh JWKS once on unknown `kid`.
    let jwks = match state.oidc.get_jwks(&discovery.jwks_uri, false).await {
        Ok(set) => set,
        Err(err) => {
            tracing::error!(error = %err, "failed fetching JWKS");
            return (StatusCode::BAD_GATEWAY, "failed fetching JWKS").into_response();
        }
    };

    let claims = match verify_id_token(
        &id_token,
        &jwks,
        &oidc_cfg.issuer_url,
        &oidc_cfg.client_id,
        &pending.nonce,
    ) {
        Ok(c) => c,
        Err(msg) if msg.contains("not found in JWKS") => {
            let refreshed = match state.oidc.get_jwks(&discovery.jwks_uri, true).await {
                Ok(set) => set,
                Err(err) => {
                    tracing::error!(error = %err, "failed refreshing JWKS");
                    return (StatusCode::BAD_GATEWAY, "failed fetching JWKS").into_response();
                }
            };
            match verify_id_token(
                &id_token,
                &refreshed,
                &oidc_cfg.issuer_url,
                &oidc_cfg.client_id,
                &pending.nonce,
            ) {
                Ok(c) => c,
                Err(err_msg) => {
                    tracing::warn!(reason = %err_msg, "ID token validation failed after JWKS refresh");
                    return (StatusCode::FORBIDDEN, err_msg).into_response();
                }
            }
        }
        Err(msg) => {
            tracing::warn!(reason = %msg, "ID token validation failed");
            return (StatusCode::FORBIDDEN, msg).into_response();
        }
    };

    let Some(subject) = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return (StatusCode::FORBIDDEN, "ID token missing sub claim").into_response();
    };

    let mut email = claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut name = claims
        .get("name")
        .or_else(|| claims.get("preferred_username"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut groups = extract_groups(&claims);

    // Optional userinfo enrichment if groups or email are absent in id_token.
    // OIDC Core §5.3.4: MUST verify userinfo `sub` matches ID token `sub`.
    if (groups.is_empty() || email.is_none())
        && let (Some(userinfo_url), Some(access_token)) =
            (&discovery.userinfo_endpoint, &token_resp.access_token)
        && let Ok(resp) = state
            .oidc
            .http
            .get(userinfo_url)
            .bearer_auth(access_token)
            .send()
            .await
        && resp.status().is_success()
        && let Ok(ui_bytes) = read_bounded_bytes(resp, MAX_OIDC_HTTP_BYTES).await
        && let Ok(ui_claims) = serde_json::from_slice::<Value>(&ui_bytes)
        && ui_claims.get("sub").and_then(Value::as_str) == Some(subject.as_str())
    {
        if email.is_none() {
            email = ui_claims
                .get("email")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if name.is_none() {
            name = ui_claims
                .get("name")
                .or_else(|| ui_claims.get("preferred_username"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if groups.is_empty() {
            groups = extract_groups(&ui_claims);
        }
    }

    // Enforce `OIDC_ALLOWED_GROUPS` (`INV-SEC-03`).
    if !is_group_allowed(&groups, &oidc_cfg.allowed_groups) {
        tracing::warn!(subject = %subject, "OIDC user denied by OIDC_ALLOWED_GROUPS");
        return (
            StatusCode::FORBIDDEN,
            "your account is not in an allowed OIDC group",
        )
            .into_response();
    }

    let expires_at = now + Duration::days(SESSION_TTL_DAYS);
    let created = match state.with_store(|store| {
        store.create_session(
            &subject,
            email.as_deref(),
            name.as_deref(),
            &groups,
            expires_at,
            now,
        )
    }) {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(error = %err, "failed creating OIDC session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session error").into_response();
        }
    };

    let secure_attr = if state.config.cookie_secure() {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{secure_attr}",
        created.plaintext_token,
        SESSION_TTL_DAYS * 86_400
    );

    let clear_binding = format!(
        "{LOGIN_BINDING_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/auth/callback; Max-Age=0{secure_attr}"
    );
    let safe_redirect = sanitize_next_path(Some(&pending.redirect_to));
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    if let Ok(loc) = HeaderValue::from_str(&safe_redirect) {
        resp.headers_mut().insert(LOCATION, loc);
    }
    if let Ok(cval) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(SET_COOKIE, cval);
    }
    if let Ok(bval) = HeaderValue::from_str(&clear_binding) {
        resp.headers_mut().append(SET_COOKIE, bval);
    }
    resp
}

async fn handle_logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let secure_attr = if state.config.cookie_secure() {
        "; Secure"
    } else {
        ""
    };
    let clear_cookie =
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure_attr}");

    let mut delete_failed = false;
    if let Some(admin) = resolve_admin_session(&state, &headers) {
        if let Err(resp) = verify_csrf_request(
            &state,
            &headers,
            &admin,
            fields.get("_csrf").map(String::as_str),
        ) {
            return resp;
        }
        if let Some(token) = extract_session_cookie(&headers)
            && let Err(err) = state.with_store(|store| store.delete_session(&token))
        {
            tracing::error!(error = %err, "failed revoking OIDC session during logout");
            delete_failed = true;
        }
    }

    if delete_failed {
        let mut resp = (
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to revoke server session; browser cookie cleared",
        )
            .into_response();
        if let Ok(cval) = HeaderValue::from_str(&clear_cookie) {
            resp.headers_mut().append(SET_COOKIE, cval);
        }
        return resp;
    }

    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    resp.headers_mut()
        .insert(LOCATION, HeaderValue::from_static("/auth/login"));
    if let Ok(cval) = HeaderValue::from_str(&clear_cookie) {
        resp.headers_mut().append(SET_COOKIE, cval);
    }
    resp
}

/// Resolves the current admin session for UI routes, re-checking `OIDC_ALLOWED_GROUPS`.
pub fn resolve_admin_session(state: &AppState, headers: &HeaderMap) -> Option<AuthenticatedAdmin> {
    if state.config.auth_mode == AuthMode::None {
        return Some(AuthenticatedAdmin {
            session_key: "dev-local".to_owned(),
            csrf_token: state.dev_csrf_token.clone(),
            subject: "dev-local".to_owned(),
            display_name: "Local Dev (Auth Disabled)".to_owned(),
            email: None,
            groups: vec!["dev".to_owned()],
            auth_bypassed: true,
        });
    }

    let token = extract_session_cookie(headers)?;
    let session = state
        .with_store(|store| store.get_valid_session(&token, Utc::now()))
        .ok()??;
    if let Some(oidc_cfg) = &state.config.oidc
        && !is_group_allowed(&session.groups, &oidc_cfg.allowed_groups)
    {
        return None;
    }

    let display_name = session
        .name
        .clone()
        .or_else(|| session.email.clone())
        .unwrap_or_else(|| session.subject.clone());
    let csrf_token = derive_csrf_token(&token);

    Some(AuthenticatedAdmin {
        session_key: session.id,
        csrf_token,
        subject: session.subject,
        display_name,
        email: session.email,
        groups: session.groups,
        auth_bypassed: false,
    })
}

/// Enforces defense-in-depth CSRF protection for all browser POST mutations:
/// 1. `Sec-Fetch-Site` (when present) MUST be `same-origin` (blocks both `cross-site` and sibling-subdomain `same-site`).
/// 2. `Origin` (when present) MUST strictly match `public_base_url` origin.
/// 3. Submitted `_csrf` synchronizer token MUST constant-time match the session's CSRF token.
pub fn verify_csrf_request(
    state: &AppState,
    headers: &HeaderMap,
    admin: &AuthenticatedAdmin,
    submitted_csrf: Option<&str>,
) -> Result<(), Response> {
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && !sfs.eq_ignore_ascii_case("same-origin")
    {
        return Err((StatusCode::FORBIDDEN, "cross-origin request blocked").into_response());
    }

    if let Some(origin_hdr) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !origin_matches_base_url(origin_hdr, &state.config.public_base_url)
    {
        return Err((StatusCode::FORBIDDEN, "origin mismatch blocked").into_response());
    }

    let Some(token) = submitted_csrf.filter(|s| !s.is_empty()) else {
        return Err((StatusCode::FORBIDDEN, "missing CSRF token").into_response());
    };
    if !constant_time_eq_hex(token, &admin.csrf_token) {
        return Err((StatusCode::FORBIDDEN, "invalid CSRF token").into_response());
    }

    Ok(())
}

fn derive_csrf_token(session_token: &str) -> String {
    sha256_hex(format!("vellum-csrf-v1:{session_token}").as_bytes())
}

fn origin_matches_base_url(origin_hdr: &str, base_url: &str) -> bool {
    let (Ok(origin), Ok(base)) = (
        reqwest::Url::parse(origin_hdr),
        reqwest::Url::parse(base_url),
    ) else {
        return false;
    };
    origin.scheme() == base.scheme()
        && origin.host_str() == base.host_str()
        && origin.port_or_known_default() == base.port_or_known_default()
}

fn is_group_allowed(user_groups: &[String], allowed_groups: &[String]) -> bool {
    if allowed_groups.is_empty() {
        return true;
    }
    user_groups
        .iter()
        .any(|g| allowed_groups.iter().any(|req| req.eq_ignore_ascii_case(g)))
}

fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    matches!(
        parsed.host(),
        Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost")
    ) || matches!(parsed.host(), Some(url::Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST)
        || matches!(parsed.host(), Some(url::Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST)
}

fn is_allowed_oidc_endpoint(raw: &str, allow_loopback_http: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.host().is_none() {
        return false;
    }
    match parsed.scheme() {
        "https" => true,
        "http" if allow_loopback_http => is_loopback_http_url(raw),
        _ => false,
    }
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    extract_cookie(headers, SESSION_COOKIE_NAME)
}

pub fn extract_cookie(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    let prefix = format!("{cookie_name}=");
    for hdr in headers.get_all(COOKIE) {
        let Ok(raw) = hdr.to_str() else { continue };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some(val) = trimmed.strip_prefix(&prefix) {
                let v = val.trim();
                if !v.is_empty() {
                    return Some(v.to_owned());
                }
            }
        }
    }
    None
}

// Only the transport peer is trusted. Proxied clients share the proxy's limit.
pub type Peer = Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>;
pub fn rate_limit_key(bucket: &str, peer: Peer) -> String {
    let ip = peer
        .map(|axum::Extension(axum::extract::ConnectInfo(addr))| addr.ip().to_string())
        .unwrap_or_default();
    format!("{bucket}:{ip}")
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn is_allowed_asymmetric_alg(alg: Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::RS256
            | Algorithm::RS384
            | Algorithm::RS512
            | Algorithm::PS256
            | Algorithm::PS384
            | Algorithm::PS512
            | Algorithm::ES256
            | Algorithm::ES384
            | Algorithm::EdDSA
    )
}

fn verify_id_token(
    id_token: &str,
    jwks: &JwkSet,
    expected_issuer: &str,
    expected_audience: &str,
    expected_nonce: &str,
) -> Result<Value, String> {
    let header = decode_header(id_token).map_err(|e| format!("invalid JWT header: {e}"))?;
    if !is_allowed_asymmetric_alg(header.alg) {
        return Err(format!(
            "disallowed JWT signing algorithm: {:?}",
            header.alg
        ));
    }

    let jwk = if let Some(kid) = &header.kid {
        jwks.find(kid)
            .ok_or_else(|| format!("signing key '{kid}' not found in JWKS"))?
    } else if jwks.keys.len() == 1 {
        &jwks.keys[0]
    } else {
        return Err("JWT header missing kid and JWKS has multiple keys".to_owned());
    };

    if matches!(jwk.common.public_key_use, Some(PublicKeyUse::Encryption)) {
        return Err("refusing to verify JWT with encryption-only JWK".to_owned());
    }
    if let Some(key_alg) = jwk.common.key_algorithm
        && format!("{key_alg:?}") != format!("{:?}", header.alg)
    {
        return Err(format!(
            "JWT alg {:?} does not match JWK alg {key_alg:?}",
            header.alg
        ));
    }

    let decoding_key =
        DecodingKey::from_jwk(jwk).map_err(|e| format!("unsupported JWK key: {e}"))?;
    let mut validation = Validation::new(header.alg);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_issuer(&[expected_issuer]);
    validation.set_audience(&[expected_audience]);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.leeway = 60;

    let token_data = decode::<Value>(id_token, &decoding_key, &validation)
        .map_err(|e| format!("JWT signature/claims verification failed: {e}"))?;

    // OIDC Core §3.1.3.7: if `aud` contains multiple audiences, `azp` MUST be present and
    // equal `client_id` to prevent cross-RP ID-token replay.
    if let Some(aud_arr) = token_data.claims.get("aud").and_then(Value::as_array)
        && aud_arr.len() > 1
        && token_data.claims.get("azp").and_then(Value::as_str) != Some(expected_audience)
    {
        return Err("multi-audience ID token missing matching azp claim".to_owned());
    }

    let token_nonce = token_data
        .claims
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or_else(|| "ID token missing nonce claim".to_owned())?;

    if token_nonce.len() != expected_nonce.len()
        || !bool::from(token_nonce.as_bytes().ct_eq(expected_nonce.as_bytes()))
    {
        return Err("ID token nonce mismatch".to_owned());
    }

    Ok(token_data.claims)
}

fn extract_groups(claims: &Value) -> Vec<String> {
    let Some(val) = claims.get("groups") else {
        return Vec::new();
    };
    match val {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.get("name").and_then(Value::as_str).map(str::to_owned))
            })
            .collect(),
        Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Strictly validates an internal post-login `next` path against open redirects
/// (blocks `//evil.com`, `/\evil.com`, control chars like `/%09/evil.com`, and host changes).
pub fn sanitize_next_path(next: Option<&str>) -> String {
    let Some(p) = next else {
        return "/".to_owned();
    };
    if !p.starts_with('/')
        || p.starts_with("//")
        || p.contains('\\')
        || p.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return "/".to_owned();
    }
    let Ok(base) = reqwest::Url::parse("https://vellum.invalid") else {
        return "/".to_owned();
    };
    let Ok(resolved) = base.join(p) else {
        return "/".to_owned();
    };
    if resolved.scheme() != "https" || resolved.host_str() != Some("vellum.invalid") {
        return "/".to_owned();
    }
    p.to_owned()
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn random_b64url(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_next_path_blocks_open_redirect_variants() {
        assert_eq!(sanitize_next_path(Some("/")), "/");
        assert_eq!(sanitize_next_path(Some("/ui/tokens")), "/ui/tokens");
        assert_eq!(
            sanitize_next_path(Some("/oauth/authorize?client_id=abc&state=1")),
            "/oauth/authorize?client_id=abc&state=1"
        );
        for evil in [
            "https://evil.example/",
            "//evil.example/",
            "/\\evil.example/",
            "/\t/evil.example/",
            "/\r\nSet-Cookie: a=b",
            "javascript:alert(1)",
        ] {
            assert_eq!(
                sanitize_next_path(Some(evil)),
                "/",
                "expected open redirect blocked for {evil:?}"
            );
        }
    }
}
