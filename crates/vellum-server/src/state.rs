use std::sync::Arc;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde_json::Value;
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

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub store: Store,
    pub renderer: Renderer,
    pub cache: PngCache,
    pub metrics: Arc<Metrics>,
    pub oidc: OidcRuntime,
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
            dev_csrf_token: generate_secret_token("vlm_csrf_"),
        }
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
        if let Ok(alerts) = self.store.list_active_alerts(None, now) {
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
        if let Some(cached) = self.store.get_cached_render(
            &screen.id,
            &screen.content_hash,
            target.width,
            target.height,
            target.bit_depth,
        )? && self.cache.exists_hash(&cached.png_hash)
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

        let png = self.render_screen_uncached(screen, target)?;
        let filename = self.cache.write_png(&png)?;
        self.store.put_cached_render(
            &screen.id,
            &screen.content_hash,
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

    pub fn render_screen_uncached(
        &self,
        screen: &Screen,
        target: RenderTarget,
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
            ScreenKind::Dsl => {
                let doc: ScreenDoc = serde_json::from_str(&screen.definition_json)
                    .map_err(|e| anyhow::anyhow!("invalid DSL JSON for '{}': {e}", screen.slug))?;
                self.renderer.render_dsl(&doc, target)
            }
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
