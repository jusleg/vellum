use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde_json::Value;
use tokio::sync::{Notify, Semaphore};
use vellum_core::dsl::ScreenDoc;
use vellum_core::types::{
    AlertPin, AlertSeverity, BitDepth, DitherMode, RenderTarget, RevisionAuthor, Screen, ScreenKind,
};
use vellum_render::{RenderedPng, Renderer};
use vellum_store::{Store, UpsertScreenInput, generate_secret_token};

use crate::cache::PngCache;
use crate::config::ServerConfig;
use crate::metrics::{Metrics, RenderLabels};
use crate::oidc::OidcRuntime;

const MAX_CONCURRENT_RENDERS: usize = 1;
const MAX_RATE_LIMIT_BUCKETS: usize = 1_024;

/// Bounded fixed-window in-memory rate limiter for unauthenticated auth/setup/DCR endpoints.
#[derive(Debug, Default)]
pub struct RateLimiter {
    buckets: Mutex<HashMap<String, (Instant, u32)>>,
}

impl RateLimiter {
    pub fn check(&self, key: &str, max_requests: u32, window: StdDuration) -> bool {
        let now = Instant::now();
        let Ok(mut map) = self.buckets.lock() else {
            return true;
        };
        if map.len() >= MAX_RATE_LIMIT_BUCKETS {
            map.retain(|_, (started, _)| now.duration_since(*started) < window);
            if map.len() >= MAX_RATE_LIMIT_BUCKETS {
                // Evict oldest quarter to stay strictly bounded in memory.
                let mut entries: Vec<(String, Instant)> =
                    map.iter().map(|(k, (t, _))| (k.clone(), *t)).collect();
                entries.sort_by_key(|(_, t)| *t);
                for (k, _) in entries.into_iter().take(MAX_RATE_LIMIT_BUCKETS / 4) {
                    map.remove(&k);
                }
            }
        }
        let entry = map.entry(key.to_owned()).or_insert((now, 0));
        if now.duration_since(entry.0) >= window {
            *entry = (now, 1);
            return true;
        }
        if entry.1 >= max_requests {
            return false;
        }
        entry.1 += 1;
        true
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub store: Store,
    pub renderer: Renderer,
    pub cache: PngCache,
    pub metrics: Arc<Metrics>,
    pub oidc: OidcRuntime,
    /// Bounded concurrency limiter for CPU-intensive rendering work.
    pub render_semaphore: Arc<Semaphore>,
    /// Wakes the background source poller immediately when a polled source is created/updated.
    pub poller_notify: Arc<Notify>,
    /// In-memory per-endpoint rate limiter for unauthenticated auth/DCR/setup routes.
    pub rate_limiter: Arc<RateLimiter>,
    /// Per-process CSRF secret used only when `VELLUM_AUTH_MODE=none`.
    pub dev_csrf_token: String,
}

impl AppState {
    pub fn new(
        config: ServerConfig,
        store: Store,
        renderer: Renderer,
        cache: PngCache,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            config: Arc::new(config),
            store,
            renderer,
            cache,
            metrics,
            oidc: OidcRuntime::new(),
            render_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_RENDERS)),
            poller_notify: Arc::new(Notify::new()),
            rate_limiter: Arc::new(RateLimiter::default()),
            dev_csrf_token: generate_secret_token("vlm_csrf_"),
        }
    }

    /// Give Tokio a replacement worker while synchronous SQLite may wait for its lock
    /// or disk. Single-threaded test runtimes cannot use block_in_place.
    pub fn with_store<T>(&self, op: impl FnOnce(&Store) -> T) -> T {
        use tokio::runtime::{Handle, RuntimeFlavor};
        if Handle::try_current().is_ok_and(|h| h.runtime_flavor() == RuntimeFlavor::MultiThread) {
            tokio::task::block_in_place(|| op(&self.store))
        } else {
            op(&self.store)
        }
    }

    /// Prunes stale `screen_renders` rows and unlinks unreferenced cached PNGs older than
    /// `min_age_secs` from disk. Errors are logged and never fatal.
    pub fn sweep_stale_pngs(&self, min_age_secs: u64) {
        match self.store.prune_stale_renders_and_collect_live_hashes() {
            Ok(live) => match self.cache.sweep_unreferenced(&live, min_age_secs) {
                Ok(removed) if removed > 0 => {
                    tracing::debug!(removed, "swept unreferenced PNG files from disk cache");
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "PNG cache sweep failed");
                }
            },
            Err(err) => {
                tracing::warn!(error = %err, "failed pruning stale screen_renders rows");
            }
        }
    }

    /// Async wrapper running `ensure_screen_png` on Tokio's blocking pool bounded by
    /// `render_semaphore` so CPU-heavy rasterization cannot starve async HTTP workers.
    pub async fn ensure_screen_png_async(
        self: &Arc<Self>,
        screen: Screen,
        target: RenderTarget,
        now: DateTime<Utc>,
        update_default_hash: bool,
    ) -> anyhow::Result<(String, u64)> {
        self.render_job(move |state| {
            state.ensure_screen_png(&screen, target, now, update_default_hash)
        })
        .await
    }

    pub async fn render_job<T: Send + 'static>(
        self: &Arc<Self>,
        job: impl FnOnce(&Self) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let permit = self
            .render_semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| anyhow::anyhow!("render semaphore closed"))?;
        let state = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            job(&state)
        })
        .await
        .map_err(|e| anyhow::anyhow!("render worker failed: {e}"))?
    }

    /// Seeds the 3 built-in starter preset screens on a brand-new database.
    pub fn seed_default_screens_if_empty(&self, now: DateTime<Utc>) -> anyhow::Result<()> {
        if !self.store.list_screens()?.is_empty() {
            return Ok(());
        }
        let defaults = [
            (
                "homelab-command",
                "Homelab Command Center",
                "homelab-command",
                true,
            ),
            (
                "infra-containers",
                "Infrastructure & Containers",
                "infra-containers",
                false,
            ),
            ("weather", "Local Weather", "weather", false),
        ];
        for (slug, title, preset, auto_alert) in defaults {
            self.store.upsert_screen(
                UpsertScreenInput {
                    slug: slug.to_owned(),
                    title: title.to_owned(),
                    kind: ScreenKind::Preset,
                    preset_name: Some(preset.to_owned()),
                    definition_json: "{}".to_owned(),
                    data_json: "{}".to_owned(),
                    auto_alert,
                    dither: DitherMode::Threshold,
                    bit_depth: BitDepth::One,
                    author: RevisionAuthor::System,
                    note: Some("initial seed".to_owned()),
                },
                now,
            )?;
        }
        Ok(())
    }

    /// Refreshes the Prometheus `vellum_active_alerts` gauges from SQLite.
    pub fn refresh_active_alert_metrics(&self, now: DateTime<Utc>) {
        if let Ok(alerts) = self.with_store(|store| store.list_active_alerts(None, now)) {
            let mut warn = 0i64;
            let mut critical = 0i64;
            for alert in alerts {
                match alert.severity {
                    AlertSeverity::Warn => warn += 1,
                    AlertSeverity::Critical => critical += 1,
                }
            }
            self.metrics.set_active_alert_counts(warn, critical);
        }
    }

    /// Returns a cached `(filename, render_ms)` for `screen` at `target`, or renders,
    /// writes to `PngCache`, and records in `screen_renders`.
    pub fn ensure_screen_png(
        &self,
        screen: &Screen,
        target: RenderTarget,
        now: DateTime<Utc>,
        update_default_hash: bool,
    ) -> anyhow::Result<(String, u64)> {
        self.render_and_cache(screen, target, now, update_default_hash, false)
    }

    pub(crate) fn render_and_cache(
        &self,
        screen: &Screen,
        target: RenderTarget,
        now: DateTime<Utc>,
        update_default_hash: bool,
        force: bool,
    ) -> anyhow::Result<(String, u64)> {
        let prepared = if screen.kind == ScreenKind::Dsl {
            Some(self.prepare_layout(
                serde_json::from_str(&screen.definition_json)?,
                target,
                now,
            )?)
        } else {
            None
        };
        let cache_key = prepared
            .as_ref()
            .and_then(|(_, key)| key.as_deref())
            .unwrap_or(&screen.content_hash);
        if !force
            && let Some(cached) = self.store.get_cached_render(
                &screen.id,
                cache_key,
                target.width,
                target.height,
                target.bit_depth,
            )?
            && self.cache.exists_hash(&cached.png_hash)
        {
            if update_default_hash {
                self.store.update_default_rendered_hash_if_content_matches(
                    &screen.id,
                    &screen.content_hash,
                    &cached.png_hash,
                    now,
                )?;
            }
            return Ok((format!("{}.png", cached.png_hash), 0));
        }

        let png =
            self.render_screen_uncached(screen, target, prepared.as_ref().map(|(doc, _)| doc))?;
        let filename = self.cache.write_png(&png)?;
        self.store.put_cached_render(
            &screen.id,
            cache_key,
            target.width,
            target.height,
            target.bit_depth,
            &png.sha256,
            now,
        )?;
        if update_default_hash {
            self.store.update_default_rendered_hash_if_content_matches(
                &screen.id,
                &screen.content_hash,
                &png.sha256,
                now,
            )?;
        }
        Ok((filename, png.render_ms))
    }

    /// Cache the fields that actually reach the display, including stale markers.
    /// Never persist resolved source values into a screen revision.
    pub(crate) fn prepare_layout(
        &self,
        mut layout: Value,
        target: RenderTarget,
        now: DateTime<Utc>,
    ) -> anyhow::Result<(ScreenDoc, Option<String>)> {
        let bound = self.store.resolve_layout(&mut layout, now)?;
        let key = if bound {
            Some(vellum_store::sha256_hex(&serde_json::to_vec(&(
                "bound-v1",
                target.dither,
                &layout,
            ))?))
        } else {
            None
        };
        Ok((serde_json::from_value(layout)?, key))
    }

    fn render_screen_uncached(
        &self,
        screen: &Screen,
        target: RenderTarget,
        layout: Option<&ScreenDoc>,
    ) -> anyhow::Result<RenderedPng> {
        let labels = RenderLabels {
            slug: screen.slug.clone(),
            kind: screen.kind.as_str().to_owned(),
        };
        let result = match screen.kind {
            ScreenKind::Preset => {
                let preset = screen.preset_name.as_deref().unwrap_or(&screen.slug);
                let data: Value = serde_json::from_str(&screen.data_json)
                    .unwrap_or(Value::Object(Default::default()));
                self.renderer.render_preset(preset, &data, target)
            }
            ScreenKind::Dsl => self.renderer.render_dsl(
                layout.ok_or_else(|| anyhow::anyhow!("missing layout"))?,
                target,
            ),
            ScreenKind::Svg => {
                let svg = extract_svg_source(&screen.definition_json);
                self.renderer.render_svg(&svg, target)
            }
            ScreenKind::Image => {
                let raw = extract_image_bytes(&screen.definition_json)?;
                self.renderer.render_image(&raw, target)
            }
        };

        match result {
            Ok(png) => {
                self.metrics
                    .screen_render_duration_seconds
                    .get_or_create(&labels)
                    .observe(png.render_ms as f64 / 1000.0);
                Ok(png)
            }
            Err(err) => {
                self.metrics
                    .screen_render_errors_total
                    .get_or_create(&labels)
                    .inc();
                Err(err.into())
            }
        }
    }

    pub fn ensure_alert_png(
        &self,
        alert: &AlertPin,
        target: RenderTarget,
    ) -> anyhow::Result<String> {
        let png = self.renderer.render_alert_pin(alert, target)?;
        let labels = RenderLabels {
            slug: "alert-pin".to_owned(),
            kind: "preset".to_owned(),
        };
        self.metrics
            .screen_render_duration_seconds
            .get_or_create(&labels)
            .observe(png.render_ms as f64 / 1000.0);
        let filename = self.cache.write_png(&png)?;
        Ok(filename)
    }

    pub fn ensure_fallback_png(&self, target: RenderTarget) -> anyhow::Result<String> {
        let png = self.renderer.render_empty_fallback(target)?;
        let filename = self.cache.write_png(&png)?;
        Ok(filename)
    }

    pub fn device_image_url(&self, filename: &str) -> String {
        format!("{}/screens/{filename}", self.config.device_base_url)
    }
}

fn extract_svg_source(definition_json: &str) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(definition_json)
        && let Some(s) = map.get("svg").and_then(Value::as_str)
    {
        return s.to_owned();
    }
    if let Ok(Value::String(s)) = serde_json::from_str::<Value>(definition_json) {
        return s;
    }
    definition_json.to_owned()
}

fn extract_image_bytes(definition_json: &str) -> anyhow::Result<Vec<u8>> {
    let encoded = if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(definition_json)
        && let Some(s) = map
            .get("image_base64")
            .or_else(|| map.get("base64"))
            .and_then(Value::as_str)
    {
        s.to_owned()
    } else if let Ok(Value::String(s)) = serde_json::from_str::<Value>(definition_json) {
        s
    } else {
        definition_json.trim().to_owned()
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| anyhow::anyhow!("invalid base64 image payload: {e}"))?;
    Ok(bytes)
}
