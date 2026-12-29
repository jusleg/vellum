use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY,
    STRICT_TRANSPORT_SECURITY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde_json::json;
use tower_http::trace::TraceLayer;
use vellum_core::protocol::{DeviceLogRequest, DisplayResponse, SetupResponse, WebhookResponse};
use vellum_core::scheduler::ScheduleSelection;
use vellum_core::types::{
    BitDepth, DitherMode, RenderTarget, TokenScope, normalize_mac, validate_dimensions,
    validate_slug,
};
use vellum_core::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MAX_WEBHOOK_BYTES};
use vellum_store::{DEFAULT_DEVICE_LOG_RING_SIZE, RegisterDeviceInput, StoreError, TelemetryInput};

use crate::cache::CacheReadError;
use crate::mcp::mcp_router;
use crate::metrics::{DeviceLabels, WebhookLabels};
use crate::oauth::oauth_router;
use crate::oidc::{oidc_router, rate_limit_key};
use crate::state::AppState;
use crate::ui::ui_router;

const MAX_DEVICE_LOG_BYTES: usize = 256 * 1024;
const REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(30);
const SETUP_RATE_LIMIT_MAX: u32 = 10;
const SETUP_RATE_LIMIT_WINDOW: StdDuration = StdDuration::from_secs(60);

/// Main public/LAN HTTP router (does NOT serve `/metrics`, which runs on its own listener).
pub fn app_router(state: Arc<AppState>) -> Router {
    let webhook_route = Router::new()
        .route("/api/webhooks/{slug}", post(handle_webhook))
        .route("/api/sources/{name}", post(handle_source))
        .layer(DefaultBodyLimit::max(MAX_WEBHOOK_BYTES));

    let log_route = Router::new()
        .route("/api/log", post(handle_log))
        .layer(DefaultBodyLimit::max(MAX_DEVICE_LOG_BYTES));

    Router::new()
        .route("/up", get(handle_health))
        .route("/api/setup", get(handle_setup))
        .route("/api/display", get(handle_display))
        .route("/screens/{filename}", get(handle_screen_png))
        .merge(log_route)
        .merge(webhook_route)
        .merge(mcp_router())
        .merge(oauth_router())
        .merge(oidc_router())
        .merge(ui_router())
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_headers_middleware,
        ))
        .layer(middleware::from_fn(request_timeout_middleware))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn request_timeout_middleware(req: Request, next: Next) -> Response {
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(req)).await {
        Ok(resp) => resp,
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({ "error": "request timed out" })),
        )
            .into_response(),
    }
}

async fn security_headers_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers
        .entry(X_FRAME_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("DENY"));
    headers
        .entry(X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers
        .entry(REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("same-origin"));
    headers.entry(CONTENT_SECURITY_POLICY).or_insert_with(|| {
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        )
    });
    if state.config.cookie_secure() {
        headers
            .entry(STRICT_TRANSPORT_SECURITY)
            .or_insert_with(|| HeaderValue::from_static("max-age=31536000; includeSubDomains"));
    }
    resp
}

async fn handle_health() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({ "status": "ok", "service": "vellum" })),
    )
}

async fn handle_setup(
    State(state): State<Arc<AppState>>,
    peer: crate::oidc::Peer,
    headers: HeaderMap,
) -> Response {
    if !state.config.allow_device_setup {
        return json_error(
            StatusCode::FORBIDDEN,
            "device auto-provisioning is disabled (VELLUM_ALLOW_DEVICE_SETUP=false)",
        );
    }

    let rl_key = rate_limit_key("device_setup", peer);
    if !state
        .rate_limiter
        .check(&rl_key, SETUP_RATE_LIMIT_MAX, SETUP_RATE_LIMIT_WINDOW)
    {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many device setup requests; try again shortly",
        );
    }

    let Some(raw_mac) = header_str(&headers, "ID") else {
        return json_error(StatusCode::BAD_REQUEST, "missing ID (MAC) header");
    };
    let mac = normalize_mac(raw_mac);
    if mac.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "empty ID (MAC) header");
    }

    // Prepare the welcome fallback PNG BEFORE committing device registration so a render
    // or cache failure never leaves an already-registered MAC whose one-time API key was lost.
    let target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: BitDepth::One,
        dither: DitherMode::Threshold,
    };
    let filename = match state
        .render_job(move |s| s.ensure_fallback_png(target))
        .await
    {
        Ok(f) => f,
        Err(err) => {
            tracing::error!(error = %err, "failed to render setup image");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to render image");
        }
    };

    let now = Utc::now();
    let input = RegisterDeviceInput::new(mac.clone(), format!("TRMNL {mac}"));
    let registered = match state.with_store(|store| store.register_or_repair_device(input, now)) {
        Ok(reg) => reg,
        Err(err) => return store_error_response(err),
    };
    tracing::info!(
        mac = %registered.device.mac,
        friendly_id = %registered.device.friendly_id,
        device_name = %registered.device.name,
        "device paired via /api/setup"
    );

    let resp = SetupResponse {
        status: 200,
        api_key: registered.api_key,
        friendly_id: registered.device.friendly_id,
        image_url: state.device_image_url(&filename),
        message: "Welcome to Vellum".to_owned(),
    };
    (StatusCode::OK, Json(resp)).into_response()
}

async fn handle_display(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(access_token) = header_str(&headers, "Access-Token") else {
        return json_error(StatusCode::UNAUTHORIZED, "missing Access-Token header");
    };
    let optional_mac = header_str(&headers, "ID");

    let device = match state
        .with_store(|store| store.authenticate_device(access_token, optional_mac))
    {
        Ok(d) => d,
        Err(StoreError::Unauthorized(msg)) => return json_error(StatusCode::UNAUTHORIZED, &msg),
        Err(err) => return store_error_response(err),
    };

    let now = Utc::now();
    let battery_voltage = header_str(&headers, "Battery-Voltage")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite());
    let rssi = header_str(&headers, "RSSI").and_then(|v| v.parse::<i32>().ok());
    let fw_version = header_str(&headers, "FW-Version").map(str::to_owned);
    let req_width = header_str(&headers, "Width").and_then(|v| v.parse::<u32>().ok());
    let req_height = header_str(&headers, "Height").and_then(|v| v.parse::<u32>().ok());

    let (width, height) = match (req_width, req_height) {
        (Some(w), Some(h)) if validate_dimensions(w, h).is_ok() => (w, h),
        _ => (device.width, device.height),
    };

    // Step 1 (SPEC §6): record telemetry and maintain critical-battery pin BEFORE scheduling.
    if let Err(err) = state.with_store(|store| {
        store.record_telemetry_and_maintain_battery_pin(
            TelemetryInput {
                device_id: device.id.clone(),
                battery_voltage,
                rssi,
                fw_version,
                screen_id: None,
            },
            state.config.critical_battery_volts,
            now,
        )
    }) {
        tracing::error!(error = %err, device_id = %device.id, "telemetry recording failed");
        return store_error_response(err);
    }

    // Update Prometheus device telemetry gauges & wake counter.
    let dev_labels = DeviceLabels {
        device: device.name.clone(),
        mac: device.mac.clone(),
    };
    if let Some(v) = battery_voltage.filter(|v| v.is_finite()) {
        state
            .metrics
            .device_battery_volts
            .get_or_create(&dev_labels)
            .set(v);
    }
    if let Some(r) = rssi {
        state
            .metrics
            .device_rssi_dbm
            .get_or_create(&dev_labels)
            .set(i64::from(r));
    }
    state
        .metrics
        .device_last_seen_timestamp_seconds
        .get_or_create(&dev_labels)
        .set(now.timestamp() as f64);
    state
        .metrics
        .device_wakes_total
        .get_or_create(&dev_labels)
        .inc();

    // Step 2 (SPEC §6): atomic BEGIN IMMEDIATE Smart Scheduler evaluation.
    let wake = match state.with_store(|store| {
        store.evaluate_and_advance_wake(&device.id, now, &state.config.timezone)
    }) {
        Ok(w) => w,
        Err(err) => return store_error_response(err),
    };

    state.refresh_active_alert_metrics(now);

    let default_target = RenderTarget {
        width,
        height,
        bit_depth: device.bit_depth,
        dither: DitherMode::Threshold,
    };

    let filename = match &wake.decision.selection {
        ScheduleSelection::AlertPin(alert) => {
            if let Some(screen) = &wake.screen {
                let target = RenderTarget {
                    width,
                    height,
                    bit_depth: device.bit_depth,
                    dither: screen.dither,
                };
                match state
                    .ensure_screen_png_async(screen.clone(), target, now, false)
                    .await
                {
                    Ok((f, _)) => f,
                    Err(err) => {
                        tracing::error!(error = %err, "alert screen render failed; falling back to built-in alert");
                        let alert = alert.clone();
                        match state
                            .render_job(move |s| s.ensure_alert_png(&alert, default_target))
                            .await
                        {
                            Ok(f) => f,
                            Err(e) => {
                                tracing::error!(error = %e, "built-in alert render failed");
                                return json_error(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    "render error",
                                );
                            }
                        }
                    }
                }
            } else {
                let alert = alert.clone();
                match state
                    .render_job(move |s| s.ensure_alert_png(&alert, default_target))
                    .await
                {
                    Ok(f) => f,
                    Err(err) => {
                        tracing::error!(error = %err, "built-in alert render failed");
                        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "render error");
                    }
                }
            }
        }
        ScheduleSelection::Screen { .. } => {
            let Some(screen) = &wake.screen else {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "scheduled screen missing",
                );
            };
            let target = RenderTarget {
                width,
                height,
                bit_depth: device.bit_depth,
                dither: screen.dither,
            };
            match state
                .ensure_screen_png_async(screen.clone(), target, now, false)
                .await
            {
                Ok((f, _)) => f,
                Err(err) => {
                    tracing::error!(error = %err, slug = %screen.slug, "screen render failed");
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, "render error");
                }
            }
        }
        ScheduleSelection::EmptyFallback => match state
            .render_job(move |s| s.ensure_fallback_png(default_target))
            .await
        {
            Ok(f) => f,
            Err(err) => {
                tracing::error!(error = %err, "fallback render failed");
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, "render error");
            }
        },
    };

    // INV-FW-01 enforced by DisplayResponse::new construction.
    let resp = DisplayResponse::new(
        state.device_image_url(&filename),
        filename,
        wake.decision.refresh_rate_secs,
    );
    (StatusCode::OK, Json(resp)).into_response()
}

async fn handle_log(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    let Some(access_token) = header_str(&headers, "Access-Token") else {
        return json_error(StatusCode::UNAUTHORIZED, "missing Access-Token header");
    };
    let optional_mac = header_str(&headers, "ID");

    let device = match state
        .with_store(|store| store.authenticate_device(access_token, optional_mac))
    {
        Ok(d) => d,
        Err(StoreError::Unauthorized(msg)) => return json_error(StatusCode::UNAUTHORIZED, &msg),
        Err(err) => return store_error_response(err),
    };

    let body = match Bytes::from_request(request, &state).await {
        Ok(bytes) => bytes,
        Err(err) => return err.into_response(),
    };
    // Parse JSON only AFTER device authentication succeeds.
    let payload: DeviceLogRequest = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid device log JSON"),
    };

    let raw_json = match serde_json::to_string(&payload) {
        Ok(s) => s,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, &err.to_string()),
    };

    if let Err(err) = state.with_store(|store| {
        store.append_device_log(
            &device.id,
            &raw_json,
            Utc::now(),
            DEFAULT_DEVICE_LOG_RING_SIZE,
        )
    }) {
        return store_error_response(err);
    }

    tracing::info!(
        device_id = %device.id,
        mac = %device.mac,
        entries = payload.log.logs_array.len(),
        "received device diagnostic log"
    );
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_screen_png(
    State(state): State<Arc<AppState>>,
    Path(filename): Path<String>,
) -> Response {
    match state.cache.read_png(&filename) {
        Ok(Some(bytes)) => (
            StatusCode::OK,
            [
                (CONTENT_TYPE, "image/png"),
                (CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => json_error(StatusCode::NOT_FOUND, "screen image not found"),
        Err(CacheReadError::InvalidFilename(err)) => {
            json_error(StatusCode::BAD_REQUEST, &err.to_string())
        }
        Err(CacheReadError::Io(err)) => {
            tracing::error!(error = %err, "failed reading cached PNG");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "cache read failed")
        }
    }
}

async fn handle_webhook(
    State(state): State<Arc<AppState>>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    // Bucket unauthenticated / invalid-slug metrics under fixed low-cardinality labels
    // so arbitrary probing cannot cause Prometheus time-series memory exhaustion.
    if let Err(err) = validate_slug(&slug) {
        record_webhook_metric(&state, "_invalid", "400");
        return json_error(StatusCode::BAD_REQUEST, &err.to_string());
    }

    let Some(token) = bearer_token(&headers) else {
        record_webhook_metric(&state, "_unauthorized", "401");
        return json_error(StatusCode::UNAUTHORIZED, "missing Bearer token");
    };

    let now = Utc::now();
    if let Err(err) =
        state.with_store(|store| store.verify_token(token, TokenScope::Webhook, Some(&slug), now))
    {
        let status = match err {
            StoreError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            _ => StatusCode::FORBIDDEN,
        };
        record_webhook_metric(&state, "_unauthorized", status.as_str());
        return json_error(status, "unauthorized webhook token");
    }

    let body = match Bytes::from_request(request, &state).await {
        Ok(bytes) => bytes,
        Err(err) => return err.into_response(),
    };
    if body.len() > MAX_WEBHOOK_BYTES {
        record_webhook_metric(&state, &slug, "413");
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "webhook payload exceeds 128 KiB",
        );
    }

    let data_json = match std::str::from_utf8(&body) {
        Ok(s) => s,
        Err(_) => {
            record_webhook_metric(&state, &slug, "400");
            return json_error(
                StatusCode::BAD_REQUEST,
                "webhook body must be valid UTF-8 JSON",
            );
        }
    };
    if serde_json::from_str::<serde_json::Value>(data_json).is_err() {
        record_webhook_metric(&state, &slug, "400");
        return json_error(StatusCode::BAD_REQUEST, "webhook body must be valid JSON");
    }

    let push_res = match state.with_store(|store| store.apply_webhook_push(&slug, data_json, now)) {
        Ok(r) => r,
        Err(StoreError::NotFound(_)) => {
            record_webhook_metric(&state, &slug, "404");
            return json_error(StatusCode::NOT_FOUND, "screen not found");
        }
        Err(err) => {
            record_webhook_metric(&state, &slug, "500");
            return store_error_response(err);
        }
    };

    let preview_target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: push_res.screen.bit_depth,
        dither: push_res.screen.dither,
    };

    let (filename, render_ms) = match state
        .ensure_screen_png_async(push_res.screen, preview_target, now, true)
        .await
    {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(error = %err, slug = %slug, "webhook render failed");
            record_webhook_metric(&state, &slug, "500");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "render failed");
        }
    };

    state.refresh_active_alert_metrics(now);
    record_webhook_metric(&state, &slug, "200");

    let rendered_hash = filename.trim_end_matches(".png").to_owned();
    (
        StatusCode::OK,
        Json(WebhookResponse {
            slug,
            rendered_hash,
            render_ms,
        }),
    )
        .into_response()
}

fn record_webhook_metric(state: &AppState, slug: &str, status: &str) {
    state
        .metrics
        .webhook_requests_total
        .get_or_create(&WebhookLabels {
            slug: slug.to_owned(),
            status: status.to_owned(),
        })
        .inc();
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = header_str(headers, AUTHORIZATION.as_str())?;
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))?;
    let trimmed = token.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn store_error_response(err: StoreError) -> Response {
    match err {
        StoreError::NotFound(m) => json_error(StatusCode::NOT_FOUND, &m),
        StoreError::Conflict(m) => json_error(StatusCode::CONFLICT, &m),
        StoreError::Unauthorized(m) => json_error(StatusCode::UNAUTHORIZED, &m),
        StoreError::InvalidInput(m) => json_error(StatusCode::BAD_REQUEST, &m),
        other => {
            tracing::error!(error = %other, "internal store error");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
        }
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

async fn handle_source(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let Some(token) = bearer_token(&headers) else {
        return json_error(StatusCode::UNAUTHORIZED, "missing source token");
    };
    let credential = match state
        .with_store(|s| s.verify_token(token, TokenScope::Source, Some(&name), Utc::now()))
    {
        Ok(t) => t,
        Err(e) => return store_error_response(e),
    };
    let bytes = match Bytes::from_request(request, &state).await {
        Ok(b) => b,
        Err(e) => return e.into_response(),
    };
    let Ok(data) = serde_json::from_slice(&bytes) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid JSON");
    };
    match state.with_store(|s| s.push_source(&name, &data, Some(&credential.id), Utc::now())) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => store_error_response(e),
    }
}
