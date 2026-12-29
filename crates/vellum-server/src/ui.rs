use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, PRAGMA};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use chrono::{Duration, Utc};
use rust_embed::Embed;
use serde::Deserialize;
use vellum_core::scheduler::TimeWindow;
use vellum_core::types::{
    AlertSeverity, BitDepth, RenderTarget, RevisionAuthor, TokenScope, validate_slug,
};
use vellum_core::{DAYS_MASK_ALL, DEFAULT_HEIGHT, DEFAULT_WIDTH};
use vellum_store::{
    RegisterDeviceInput, SetPlaylistInput, SetPlaylistItemInput, UpdateDeviceSettingsInput,
    UpsertAlertPinInput,
};

use crate::oidc::{AuthenticatedAdmin, resolve_admin_session, verify_csrf_request};
use crate::state::AppState;

#[derive(Embed)]
#[folder = "../../web/"]
struct WebAssets;

pub fn ui_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/static/{*path}", get(handle_static))
        .route("/", get(handle_overview))
        .route("/ui/alerts", post(handle_pin_alert))
        .route("/ui/alerts/{key}/clear", post(handle_clear_alert))
        .route("/ui/screens/{slug}", get(handle_screen_detail))
        .route("/ui/screens/{slug}/render", post(handle_render_screen))
        .route("/ui/screens/{slug}/delete", post(handle_delete_screen))
        .route(
            "/ui/screens/{slug}/rollback/{rev}",
            post(handle_rollback_screen),
        )
        .route("/ui/devices", get(handle_devices))
        .route("/ui/devices", post(handle_register_device))
        .route(
            "/ui/devices/{id}/settings",
            post(handle_update_device_settings),
        )
        .route("/ui/devices/{id}/playlist", post(handle_save_playlist))
        .route("/ui/tokens", get(handle_tokens))
        .route("/ui/tokens", post(handle_create_token))
        .route("/ui/tokens/{id}/revoke", post(handle_revoke_token))
        .route(
            "/ui/oauth-tokens/{id}/revoke",
            post(handle_revoke_oauth_token),
        )
}

async fn handle_static(Path(path): Path<String>) -> Response {
    let trimmed = path.trim_start_matches('/');
    let Some(file) = WebAssets::get(trimmed) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = if trimmed.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if trimmed.ends_with(".js") {
        "application/javascript; charset=utf-8"
    } else if trimmed.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    };
    (
        StatusCode::OK,
        [
            (CONTENT_TYPE, mime),
            (CACHE_CONTROL, "public, max-age=86400"),
        ],
        file.data.into_owned(),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct FlashQuery {
    #[serde(default)]
    ok: Option<String>,
    #[serde(default)]
    err: Option<String>,
}

struct AlertRowView {
    key: String,
    key_encoded: String,
    title: String,
    message: String,
    severity: String,
}

struct ScreenCardView {
    slug: String,
    title: String,
    kind: String,
    current_revision: i64,
    auto_alert: bool,
    preview_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CsrfOnlyForm {
    #[serde(default, rename = "_csrf")]
    csrf: String,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewTemplate {
    page_title: String,
    active_nav: &'static str,
    auth_bypassed: bool,
    user_name: String,
    csrf_token: String,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    alerts: Vec<AlertRowView>,
    screens: Vec<ScreenCardView>,
}

struct ScreenDetailView {
    slug: String,
    title: String,
    kind: String,
    dither: String,
    bit_depth: u8,
    current_revision: i64,
    definition_json: String,
    data_json: String,
}

struct RevisionRowView {
    revision: i64,
    author: String,
    note: String,
    created_at: String,
}

#[derive(Template)]
#[template(path = "screen_detail.html")]
struct ScreenDetailTemplate {
    page_title: String,
    active_nav: &'static str,
    auth_bypassed: bool,
    user_name: String,
    csrf_token: String,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    screen: ScreenDetailView,
    preview_url: Option<String>,
    revisions: Vec<RevisionRowView>,
}

struct PlaylistRowView {
    screen_id: String,
    slug: String,
    title: String,
    enabled: bool,
    position: i64,
    start_str: String,
    end_str: String,
}

struct DevicePanelView {
    id: String,
    name: String,
    mac: String,
    friendly_id: String,
    width: u32,
    height: u32,
    bit_depth: u8,
    timezone: String,
    timezone_input: String,
    last_seen: String,
    latest_battery: String,
    latest_rssi: String,
    latest_fw: String,
    telemetry_count: usize,
    battery_points: String,
    rssi_points: String,
    cursor_index: usize,
    default_refresh_secs: u32,
    quiet_start_str: String,
    quiet_end_str: String,
    quiet_refresh_secs: u32,
    playlist_rows: Vec<PlaylistRowView>,
}

#[derive(Template)]
#[template(path = "devices.html")]
struct DevicesTemplate {
    page_title: String,
    active_nav: &'static str,
    auth_bypassed: bool,
    user_name: String,
    csrf_token: String,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    created_device_key: Option<String>,
    server_timezone: String,
    devices: Vec<DevicePanelView>,
}

struct TokenRowView {
    id: String,
    name: String,
    scope: String,
    screen_slug: String,
    created_at: String,
    last_used: String,
    revoked: bool,
}

struct OAuthTokenRowView {
    id: String,
    client_name: String,
    subject: String,
    scopes: Vec<String>,
    created_at: String,
    last_used: String,
    revoked: bool,
}

#[derive(Template)]
#[template(path = "tokens.html")]
struct TokensTemplate {
    page_title: String,
    active_nav: &'static str,
    auth_bypassed: bool,
    user_name: String,
    csrf_token: String,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    created_token: Option<String>,
    screen_slugs: Vec<String>,
    tokens: Vec<TokenRowView>,
    oauth_tokens: Vec<OAuthTokenRowView>,
}

async fn handle_overview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(flash): Query<FlashQuery>,
) -> Response {
    let admin = match require_admin_get(&state, &headers, "/") {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let now = Utc::now();
    let alerts_raw = state
        .with_store(|store| store.list_active_alerts(None, now))
        .unwrap_or_default();
    let alerts = alerts_raw
        .into_iter()
        .map(|a| AlertRowView {
            key_encoded: url_encode_segment(&a.key),
            key: a.key,
            title: a.title,
            message: a.message,
            severity: a.severity.as_str().to_owned(),
        })
        .collect();

    let screens_raw = state
        .with_store(|store| store.list_screens())
        .unwrap_or_default();
    let mut screens = Vec::with_capacity(screens_raw.len());
    for s in screens_raw {
        let target = RenderTarget {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            bit_depth: s.bit_depth,
            dither: s.dither,
        };
        let preview_url = match state
            .ensure_screen_png_async(s.clone(), target, now, true)
            .await
        {
            Ok((filename, _)) => Some(format!("/screens/{filename}")),
            Err(_) => s.rendered_hash.map(|h| format!("/screens/{h}.png")),
        };
        screens.push(ScreenCardView {
            slug: s.slug,
            title: s.title,
            kind: s.kind.as_str().to_owned(),
            current_revision: s.current_revision,
            auto_alert: s.auto_alert,
            preview_url,
        });
    }

    render_template_no_store(OverviewTemplate {
        page_title: "Screens".to_owned(),
        active_nav: "screens",
        auth_bypassed: admin.auth_bypassed,
        user_name: admin.display_name,
        csrf_token: admin.csrf_token,
        flash_ok: flash.ok,
        flash_err: flash.err,
        alerts,
        screens,
    })
}

#[derive(Debug, Deserialize)]
struct PinAlertForm {
    #[serde(default, rename = "_csrf")]
    csrf: String,
    key: String,
    title: String,
    message: String,
    severity: String,
    #[serde(default)]
    ttl_minutes: Option<String>,
}

async fn handle_pin_alert(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<PinAlertForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&form.csrf)) {
        return resp;
    }
    let severity = match form.severity.as_str() {
        "critical" => AlertSeverity::Critical,
        _ => AlertSeverity::Warn,
    };
    let now = Utc::now();
    let expires_at = match form
        .ttl_minutes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => match raw.parse::<i64>() {
            Ok(m) if (1..=525_600).contains(&m) => Some(now + Duration::minutes(m)),
            _ => {
                return redirect_flash(
                    "/",
                    None,
                    Some("TTL must be an integer between 1 and 525600 minutes"),
                );
            }
        },
    };

    match state.with_store(|store| {
        store.upsert_alert_pin(
            UpsertAlertPinInput {
                device_id: None,
                key: form.key.trim().to_owned(),
                title: form.title.trim().to_owned(),
                message: form.message.trim().to_owned(),
                severity,
                screen_id: None,
                expires_at,
            },
            now,
        )
    }) {
        Ok(pin) => {
            state.refresh_active_alert_metrics(now);
            redirect_flash("/", Some(&format!("Pinned alert '{}'", pin.key)), None)
        }
        Err(err) => redirect_flash("/", None, Some(&err.to_string())),
    }
}

async fn handle_clear_alert(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(key): Path<String>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    // Axum's `Path` extractor already percent-decodes the route segment once.
    let now = Utc::now();
    match state.with_store(|store| store.clear_alert_pin(&key, now)) {
        Ok(_) => {
            state.refresh_active_alert_metrics(now);
            redirect_flash("/", Some(&format!("Cleared alert '{key}'")), None)
        }
        Err(err) => redirect_flash("/", None, Some(&err.to_string())),
    }
}

async fn handle_screen_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(flash): Query<FlashQuery>,
) -> Response {
    let admin = match require_admin_get(&state, &headers, &format!("/ui/screens/{slug}")) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let Some(screen) = state
        .with_store(|store| store.get_screen_by_slug(&slug))
        .ok()
        .flatten()
    else {
        return redirect_flash("/", None, Some(&format!("Screen '{slug}' not found")));
    };
    let now = Utc::now();
    let target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: screen.bit_depth,
        dither: screen.dither,
    };
    let preview_url = match state
        .ensure_screen_png_async(screen.clone(), target, now, true)
        .await
    {
        Ok((f, _)) => Some(format!("/screens/{f}")),
        Err(_) => screen
            .rendered_hash
            .as_ref()
            .map(|h| format!("/screens/{h}.png")),
    };

    let revisions = state
        .with_store(|store| store.list_revisions(&screen.id, 30))
        .unwrap_or_default()
        .into_iter()
        .map(|r| RevisionRowView {
            revision: r.revision,
            author: r.author.as_str().to_owned(),
            note: r.note.unwrap_or_else(|| "—".to_owned()),
            created_at: r.created_at.format("%Y-%m-%d %H:%M UTC").to_string(),
        })
        .collect();

    render_template_no_store(ScreenDetailTemplate {
        page_title: screen.title.clone(),
        active_nav: "screens",
        auth_bypassed: admin.auth_bypassed,
        user_name: admin.display_name,
        csrf_token: admin.csrf_token,
        flash_ok: flash.ok,
        flash_err: flash.err,
        screen: ScreenDetailView {
            slug: screen.slug,
            title: screen.title,
            kind: screen.kind.as_str().to_owned(),
            dither: screen.dither.as_str().to_owned(),
            bit_depth: screen.bit_depth.as_u8(),
            current_revision: screen.current_revision,
            definition_json: pretty_json(&screen.definition_json),
            data_json: pretty_json(&screen.data_json),
        },
        preview_url,
        revisions,
    })
}

async fn handle_render_screen(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    if validate_slug(&slug).is_err() {
        return redirect_flash("/", None, Some("Invalid screen slug"));
    }
    let Some(screen) = state
        .with_store(|store| store.get_screen_by_slug(&slug))
        .ok()
        .flatten()
    else {
        return redirect_flash("/", None, Some("Screen not found"));
    };
    let now = Utc::now();
    let target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: screen.bit_depth,
        dither: screen.dither,
    };
    let source = screen.clone();
    match state
        .render_job(move |s| s.render_screen_uncached(&source, target))
        .await
    {
        Ok(png) => {
            if let Err(err) = state.cache.write_png(&png) {
                tracing::error!(error = %err, slug = %slug, "failed writing rendered PNG to cache");
                return redirect_flash(
                    &format!("/ui/screens/{slug}"),
                    None,
                    Some("Failed to save rendered PNG to cache"),
                );
            }
            if let Err(err) = state.with_store(|store| {
                store.put_cached_render(
                    &screen.id,
                    &screen.content_hash,
                    target.width,
                    target.height,
                    target.bit_depth,
                    &png.sha256,
                    now,
                )
            }) {
                tracing::error!(error = %err, slug = %slug, "failed persisting cached render row");
                return redirect_flash(
                    &format!("/ui/screens/{slug}"),
                    None,
                    Some("Failed to persist rendered metadata"),
                );
            }
            if let Err(err) = state.with_store(|store| {
                store.update_default_rendered_hash_if_content_matches(
                    &screen.id,
                    &screen.content_hash,
                    &png.sha256,
                    now,
                )
            }) {
                tracing::error!(error = %err, slug = %slug, "failed updating default rendered hash");
                return redirect_flash(
                    &format!("/ui/screens/{slug}"),
                    None,
                    Some("Failed to update screen preview pointer"),
                );
            }
            redirect_flash(
                &format!("/ui/screens/{slug}"),
                Some(&format!("Rendered '{slug}' in {} ms", png.render_ms)),
                None,
            )
        }
        Err(err) => redirect_flash(&format!("/ui/screens/{slug}"), None, Some(&err.to_string())),
    }
}

async fn handle_rollback_screen(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((slug, rev)): Path<(String, i64)>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    if validate_slug(&slug).is_err() {
        return redirect_flash("/", None, Some("Invalid screen slug"));
    }
    let now = Utc::now();
    match state.with_store(|store| {
        store.rollback_screen(
            &slug,
            rev,
            RevisionAuthor::Ui,
            Some(format!("UI rollback to #{rev}")),
            now,
        )
    }) {
        Ok(screen) => {
            let target = RenderTarget {
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                bit_depth: screen.bit_depth,
                dither: screen.dither,
            };
            match state
                .ensure_screen_png_async(screen.clone(), target, now, true)
                .await
            {
                Ok(_) => redirect_flash(
                    &format!("/ui/screens/{slug}"),
                    Some(&format!(
                        "Rolled back '{slug}' to #{rev} (created rev #{})",
                        screen.current_revision
                    )),
                    None,
                ),
                Err(err) => redirect_flash(
                    &format!("/ui/screens/{slug}"),
                    None,
                    Some(&format!(
                        "Rolled back to #{rev} (rev #{}), but preview render failed: {err}",
                        screen.current_revision
                    )),
                ),
            }
        }
        Err(err) => redirect_flash(&format!("/ui/screens/{slug}"), None, Some(&err.to_string())),
    }
}

async fn handle_delete_screen(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    if validate_slug(&slug).is_err() {
        return redirect_flash("/", None, Some("Invalid screen slug"));
    }
    match state.with_store(|store| store.delete_screen(&slug, false)) {
        Ok(()) => {
            state.refresh_active_alert_metrics(Utc::now());
            let cleanup = state.clone();
            tokio::task::spawn_blocking(move || cleanup.sweep_stale_pngs(300));
            redirect_flash("/", Some(&format!("Deleted screen '{slug}'")), None)
        }
        Err(err) => redirect_flash("/", None, Some(&err.to_string())),
    }
}

async fn handle_devices(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(flash): Query<FlashQuery>,
) -> Response {
    let admin = match require_admin_get(&state, &headers, "/ui/devices") {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    render_devices_page(&state, &admin, flash.ok, flash.err, None)
}

#[derive(Debug, Deserialize)]
struct RegisterDeviceForm {
    #[serde(default, rename = "_csrf")]
    csrf: String,
    name: String,
    mac: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    bit_depth: Option<u8>,
    #[serde(default)]
    timezone: Option<String>,
}

async fn handle_register_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<RegisterDeviceForm>,
) -> Response {
    let admin = match require_admin_post(&state, &headers, Some(&form.csrf)) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let mut input = RegisterDeviceInput::new(form.mac.trim(), form.name.trim());
    if let Some(w) = form.width {
        input.width = w;
    }
    if let Some(h) = form.height {
        input.height = h;
    }
    if let Some(bd) = form.bit_depth.and_then(|v| BitDepth::from_u8(v).ok()) {
        input.bit_depth = bd;
    }
    input.timezone = form
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    match state.with_store(|store| store.register_device(input, Utc::now())) {
        Ok(reg) => render_devices_page(
            &state,
            &admin,
            Some(format!("Registered device '{}'", reg.device.name)),
            None,
            Some(reg.api_key),
        ),
        Err(err) => redirect_flash("/ui/devices", None, Some(&err.to_string())),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateDeviceSettingsForm {
    #[serde(default, rename = "_csrf")]
    csrf: String,
    name: String,
    width: u32,
    height: u32,
    bit_depth: u8,
    #[serde(default)]
    timezone: Option<String>,
}

async fn handle_update_device_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Form(form): Form<UpdateDeviceSettingsForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&form.csrf)) {
        return resp;
    }
    let Ok(bit_depth) = BitDepth::from_u8(form.bit_depth) else {
        return redirect_flash(
            "/ui/devices",
            None,
            Some("Bit depth must be 1 (B&W) or 2 (4-level grayscale)"),
        );
    };

    let input = UpdateDeviceSettingsInput {
        name: form.name,
        width: form.width,
        height: form.height,
        bit_depth,
        timezone: form.timezone,
    };

    match state.with_store(|store| store.update_device_settings(&device_id, input)) {
        Ok(dev) => redirect_flash(
            "/ui/devices",
            Some(&format!(
                "Updated settings for '{}' ({}×{}, {}-bit)",
                dev.name,
                dev.width,
                dev.height,
                dev.bit_depth.as_u8()
            )),
            None,
        ),
        Err(err) => redirect_flash("/ui/devices", None, Some(&err.to_string())),
    }
}

async fn handle_save_playlist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, fields.get("_csrf").map(String::as_str))
    {
        return resp;
    }

    // Preserve any MCP-configured `days_mask` on existing playlist items so editing
    // quiet hours or item order in the Admin UI never silently wipes weekday schedules.
    let existing_days: HashMap<String, u8> = state
        .with_store(|store| store.get_playlist(&device_id))
        .ok()
        .map(|pl| {
            pl.items
                .into_iter()
                .map(|it| (it.screen_id, it.days_mask))
                .collect()
        })
        .unwrap_or_default();

    let screens = state
        .with_store(|store| store.list_screens())
        .unwrap_or_default();
    let mut ranked: Vec<(i64, SetPlaylistItemInput)> = Vec::new();
    for s in screens {
        let enabled = fields.contains_key(&format!("enabled_{}", s.id));
        if !enabled {
            continue;
        }
        let pos = fields
            .get(&format!("pos_{}", s.id))
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let start_hour = parse_form_opt_u8(fields.get(&format!("start_{}", s.id)));
        let end_hour = parse_form_opt_u8(fields.get(&format!("end_{}", s.id)));
        let days_mask = existing_days.get(&s.id).copied().unwrap_or(DAYS_MASK_ALL);
        ranked.push((
            pos,
            SetPlaylistItemInput {
                screen_id: s.id,
                enabled: true,
                start_hour,
                end_hour,
                days_mask,
            },
        ));
    }
    ranked.sort_by_key(|(pos, _)| *pos);
    let items: Vec<SetPlaylistItemInput> = ranked.into_iter().map(|(_, item)| item).collect();

    let quiet_window = Some(TimeWindow {
        start_hour: parse_form_opt_u8(fields.get("quiet_start_hour")),
        end_hour: parse_form_opt_u8(fields.get("quiet_end_hour")),
    });
    let default_refresh_secs = fields
        .get("default_refresh_secs")
        .and_then(|v| v.trim().parse::<u32>().ok());
    let quiet_refresh_secs = fields
        .get("quiet_refresh_secs")
        .and_then(|v| v.trim().parse::<u32>().ok());
    if default_refresh_secs.is_some_and(|s| s < 60) || quiet_refresh_secs.is_some_and(|s| s < 60) {
        return redirect_flash(
            "/ui/devices",
            None,
            Some("Refresh intervals must be at least 60 seconds"),
        );
    }

    match state.with_store(|store| {
        store.set_playlist(
            &device_id,
            SetPlaylistInput {
                items,
                quiet_window,
                quiet_refresh_secs,
                default_refresh_secs,
            },
            Utc::now(),
        )
    }) {
        Ok(_) => redirect_flash("/ui/devices", Some("Saved playlist and quiet hours"), None),
        Err(err) => redirect_flash("/ui/devices", None, Some(&err.to_string())),
    }
}

async fn handle_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(flash): Query<FlashQuery>,
) -> Response {
    let admin = match require_admin_get(&state, &headers, "/ui/tokens") {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    render_tokens_page(&state, &admin, flash.ok, flash.err, None)
}

#[derive(Debug, Deserialize)]
struct CreateTokenForm {
    #[serde(default, rename = "_csrf")]
    csrf: String,
    name: String,
    scope: String,
    #[serde(default)]
    screen_slug: Option<String>,
}

async fn handle_create_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CreateTokenForm>,
) -> Response {
    let admin = match require_admin_post(&state, &headers, Some(&form.csrf)) {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let Some(scope) = TokenScope::parse(form.scope.trim())
        .filter(|s| matches!(s, TokenScope::Mcp | TokenScope::Webhook))
    else {
        return redirect_flash(
            "/ui/tokens",
            None,
            Some("Invalid token scope (expected 'mcp' or 'webhook')"),
        );
    };
    let screen_slug = form
        .screen_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match state
        .with_store(|store| store.create_token(form.name.trim(), scope, screen_slug, Utc::now()))
    {
        Ok(created) => render_tokens_page(
            &state,
            &admin,
            Some(format!(
                "Created {} token '{}'",
                scope.as_str(),
                created.record.name
            )),
            None,
            Some(created.plaintext_token),
        ),
        Err(err) => redirect_flash("/ui/tokens", None, Some(&err.to_string())),
    }
}

async fn handle_revoke_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    match state.with_store(|store| store.revoke_token(&id, Utc::now())) {
        Ok(_) => redirect_flash("/ui/tokens", Some("Token revoked"), None),
        Err(err) => redirect_flash("/ui/tokens", None, Some(&err.to_string())),
    }
}

async fn handle_revoke_oauth_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(csrf): Form<CsrfOnlyForm>,
) -> Response {
    if let Err(resp) = require_admin_post(&state, &headers, Some(&csrf.csrf)) {
        return resp;
    }
    match state.with_store(|store| store.revoke_oauth_token(&id, Utc::now())) {
        Ok(_) => redirect_flash("/ui/tokens", Some("OAuth MCP connection revoked"), None),
        Err(err) => redirect_flash("/ui/tokens", None, Some(&err.to_string())),
    }
}

fn render_devices_page(
    state: &AppState,
    admin: &AuthenticatedAdmin,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    created_device_key: Option<String>,
) -> Response {
    let all_screens = state
        .with_store(|store| store.list_screens())
        .unwrap_or_default();
    let devices_raw = state
        .with_store(|store| store.list_devices())
        .unwrap_or_default();

    let mut devices = Vec::with_capacity(devices_raw.len());
    for d in devices_raw {
        let telemetry = state
            .with_store(|store| store.get_recent_telemetry(&d.id, 24))
            .unwrap_or_default();
        let latest = telemetry.first();
        let latest_battery = latest
            .and_then(|t| t.battery_voltage)
            .map(|v| format!("{v:.2}V"))
            .unwrap_or_else(|| "—".to_owned());
        let latest_rssi = latest
            .and_then(|t| t.rssi)
            .map(|r| format!("{r} dBm"))
            .unwrap_or_else(|| "—".to_owned());
        let latest_fw = latest
            .and_then(|t| t.fw_version.clone())
            .unwrap_or_else(|| "—".to_owned());

        let batt_vals: Vec<f64> = telemetry
            .iter()
            .rev()
            .filter_map(|t| t.battery_voltage)
            .collect();
        let rssi_vals: Vec<f64> = telemetry
            .iter()
            .rev()
            .filter_map(|t| t.rssi.map(f64::from))
            .collect();

        let pl = state.with_store(|store| store.get_playlist(&d.id)).ok();
        let existing_map: HashMap<String, _> = pl
            .as_ref()
            .map(|p| {
                p.items
                    .iter()
                    .map(|it| (it.screen_id.clone(), it.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let mut playlist_rows = Vec::with_capacity(all_screens.len());
        for (idx, s) in all_screens.iter().enumerate() {
            if let Some(item) = existing_map.get(&s.id) {
                playlist_rows.push(PlaylistRowView {
                    screen_id: s.id.clone(),
                    slug: s.slug.clone(),
                    title: s.title.clone(),
                    enabled: item.enabled,
                    position: item.position,
                    start_str: item.start_hour.map(|h| h.to_string()).unwrap_or_default(),
                    end_str: item.end_hour.map(|h| h.to_string()).unwrap_or_default(),
                });
            } else {
                playlist_rows.push(PlaylistRowView {
                    screen_id: s.id.clone(),
                    slug: s.slug.clone(),
                    title: s.title.clone(),
                    enabled: false,
                    position: (idx + 10) as i64,
                    start_str: String::new(),
                    end_str: String::new(),
                });
            }
        }
        playlist_rows.sort_by_key(|r| (!r.enabled, r.position));

        devices.push(DevicePanelView {
            id: d.id,
            name: d.name,
            mac: d.mac,
            friendly_id: d.friendly_id,
            width: d.width,
            height: d.height,
            bit_depth: d.bit_depth.as_u8(),
            timezone_input: d.timezone.clone().unwrap_or_default(),
            timezone: d.timezone.unwrap_or_else(|| state.config.timezone.clone()),
            last_seen: d
                .last_seen_at
                .map(|ts| ts.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_else(|| "never".to_owned()),
            latest_battery,
            latest_rssi,
            latest_fw,
            telemetry_count: telemetry.len(),
            battery_points: sparkline_points(&batt_vals, 240.0, 54.0),
            rssi_points: sparkline_points(&rssi_vals, 240.0, 54.0),
            cursor_index: pl.as_ref().map(|p| p.cursor_index).unwrap_or(0),
            default_refresh_secs: d.default_refresh_secs,
            quiet_start_str: d
                .quiet_start_hour
                .map(|h| h.to_string())
                .unwrap_or_default(),
            quiet_end_str: d.quiet_end_hour.map(|h| h.to_string()).unwrap_or_default(),
            quiet_refresh_secs: d.quiet_refresh_secs,
            playlist_rows,
        });
    }

    render_template_no_store(DevicesTemplate {
        page_title: "Devices & Playlists".to_owned(),
        active_nav: "devices",
        auth_bypassed: admin.auth_bypassed,
        user_name: admin.display_name.clone(),
        csrf_token: admin.csrf_token.clone(),
        flash_ok,
        flash_err,
        created_device_key,
        server_timezone: state.config.timezone.clone(),
        devices,
    })
}

fn render_tokens_page(
    state: &AppState,
    admin: &AuthenticatedAdmin,
    flash_ok: Option<String>,
    flash_err: Option<String>,
    created_token: Option<String>,
) -> Response {
    let screen_slugs = state
        .with_store(|store| store.list_screens())
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.slug)
        .collect();
    let tokens = state
        .with_store(|store| store.list_tokens())
        .unwrap_or_default()
        .into_iter()
        .map(|t| TokenRowView {
            id: t.id,
            name: t.name,
            scope: t.scope.as_str().to_owned(),
            screen_slug: t.screen_slug.unwrap_or_else(|| "—".to_owned()),
            created_at: t.created_at.format("%Y-%m-%d %H:%M UTC").to_string(),
            last_used: t
                .last_used_at
                .map(|ts| ts.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_else(|| "never".to_owned()),
            revoked: t.revoked_at.is_some(),
        })
        .collect();

    let oauth_tokens = state
        .with_store(|store| store.list_oauth_tokens())
        .unwrap_or_default()
        .into_iter()
        .map(|t| OAuthTokenRowView {
            id: t.id,
            client_name: t.client_name,
            subject: t.subject,
            scopes: t.scopes,
            created_at: t.created_at.format("%Y-%m-%d %H:%M UTC").to_string(),
            last_used: t
                .last_used_at
                .map(|ts| ts.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_else(|| "never".to_owned()),
            revoked: t.revoked_at.is_some(),
        })
        .collect();

    render_template_no_store(TokensTemplate {
        page_title: "Tokens".to_owned(),
        active_nav: "tokens",
        auth_bypassed: admin.auth_bypassed,
        user_name: admin.display_name.clone(),
        csrf_token: admin.csrf_token.clone(),
        flash_ok,
        flash_err,
        created_token,
        screen_slugs,
        tokens,
        oauth_tokens,
    })
}

fn require_admin_get(
    state: &AppState,
    headers: &HeaderMap,
    next: &str,
) -> Result<AuthenticatedAdmin, Response> {
    match resolve_admin_session(state, headers) {
        Some(admin) => Ok(admin),
        None => {
            let target = format!("/auth/login?next={}", url_encode_segment(next));
            Err(Redirect::to(&target).into_response())
        }
    }
}

fn require_admin_post(
    state: &AppState,
    headers: &HeaderMap,
    submitted_csrf: Option<&str>,
) -> Result<AuthenticatedAdmin, Response> {
    let Some(admin) = resolve_admin_session(state, headers) else {
        return Err((StatusCode::UNAUTHORIZED, "authentication required").into_response());
    };
    verify_csrf_request(state, headers, &admin, submitted_csrf)?;
    Ok(admin)
}

fn render_template<T: Template>(tmpl: T) -> Response {
    match tmpl.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "askama template render error");
            (StatusCode::INTERNAL_SERVER_ERROR, "template render failed").into_response()
        }
    }
}

fn render_template_no_store<T: Template>(tmpl: T) -> Response {
    let mut resp = render_template(tmpl);
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut()
        .insert(PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

fn redirect_flash(base: &str, ok: Option<&str>, err: Option<&str>) -> Response {
    let mut url = base.to_owned();
    if let Some(m) = ok {
        url.push_str(&format!("?ok={}", url_encode_segment(m)));
    } else if let Some(m) = err {
        url.push_str(&format!("?err={}", url_encode_segment(m)));
    }
    Redirect::to(&url).into_response()
}

fn parse_form_opt_u8(raw: Option<&String>) -> Option<u8> {
    raw.map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u8>().ok())
}

fn pretty_json(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| raw.to_owned())
}

fn sparkline_points(values: &[f64], width: f64, height: f64) -> String {
    if values.is_empty() {
        return String::new();
    }
    let pad = 4.0;
    if values.len() == 1 {
        let y = height * 0.5;
        return format!("{pad:.1},{y:.1} {:.1},{y:.1}", width - pad);
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(0.01);
    let step = (width - pad * 2.0) / (values.len() - 1) as f64;
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = pad + i as f64 * step;
            let norm = (*v - min) / span;
            let y = (height - pad) - norm * (height - pad * 2.0);
            format!("{x:.1},{y:.1}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn url_encode_segment(raw: &str) -> String {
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
