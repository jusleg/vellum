use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use axum::Router;
use axum::extract::State;
use axum::http::header::CONTENT_TYPE;
use axum::response::IntoResponse;
use axum::routing::get;
use prometheus_client::encoding::EncodeLabelSet;
use prometheus_client::encoding::text::encode;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::metrics::histogram::{Histogram, exponential_buckets};
use prometheus_client::registry::Registry;
use vellum_core::types::AlertSeverity;

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
pub struct DeviceLabels {
    pub device: String,
    pub mac: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
pub struct RenderLabels {
    pub slug: String,
    pub kind: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
pub struct WebhookLabels {
    pub slug: String,
    pub status: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
pub struct McpLabels {
    pub tool: String,
    pub status: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
pub struct AlertLabels {
    pub severity: String,
}

/// Prometheus metrics registry implementing all 9 metrics in `SPEC.md §10`.
pub struct Metrics {
    registry: Registry,
    pub device_battery_volts: Family<DeviceLabels, Gauge<f64, AtomicU64>>,
    pub device_rssi_dbm: Family<DeviceLabels, Gauge<i64>>,
    pub device_last_seen_timestamp_seconds: Family<DeviceLabels, Gauge<f64, AtomicU64>>,
    pub device_wakes_total: Family<DeviceLabels, Counter>,
    pub screen_render_duration_seconds: Family<RenderLabels, Histogram>,
    pub screen_render_errors_total: Family<RenderLabels, Counter>,
    pub webhook_requests_total: Family<WebhookLabels, Counter>,
    pub mcp_tool_calls_total: Family<McpLabels, Counter>,
    pub active_alerts: Family<AlertLabels, Gauge<i64>>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        let mut registry = Registry::default();

        let device_battery_volts = Family::<DeviceLabels, Gauge<f64, AtomicU64>>::default();
        registry.register(
            "vellum_device_battery_volts",
            "Last reported TRMNL device battery voltage in volts",
            device_battery_volts.clone(),
        );

        let device_rssi_dbm = Family::<DeviceLabels, Gauge<i64>>::default();
        registry.register(
            "vellum_device_rssi_dbm",
            "Last reported TRMNL device Wi-Fi RSSI in dBm",
            device_rssi_dbm.clone(),
        );

        let device_last_seen_timestamp_seconds =
            Family::<DeviceLabels, Gauge<f64, AtomicU64>>::default();
        registry.register(
            "vellum_device_last_seen_timestamp_seconds",
            "Unix timestamp in seconds when the device last polled /api/display",
            device_last_seen_timestamp_seconds.clone(),
        );

        let device_wakes_total = Family::<DeviceLabels, Counter>::default();
        registry.register(
            "vellum_device_wakes",
            "Total authenticated /api/display device wake polls",
            device_wakes_total.clone(),
        );

        let screen_render_duration_seconds =
            Family::<RenderLabels, Histogram>::new_with_constructor(|| {
                Histogram::new(exponential_buckets(0.001, 2.0, 12))
            });
        registry.register(
            "vellum_screen_render_duration_seconds",
            "Screen PNG render duration in seconds",
            screen_render_duration_seconds.clone(),
        );

        let screen_render_errors_total = Family::<RenderLabels, Counter>::default();
        registry.register(
            "vellum_screen_render_errors",
            "Total screen render errors",
            screen_render_errors_total.clone(),
        );

        let webhook_requests_total = Family::<WebhookLabels, Counter>::default();
        registry.register(
            "vellum_webhook_requests",
            "Total scoped webhook push requests by slug and status",
            webhook_requests_total.clone(),
        );

        let mcp_tool_calls_total = Family::<McpLabels, Counter>::default();
        registry.register(
            "vellum_mcp_tool_calls",
            "Total built-in MCP tool invocations by tool and status",
            mcp_tool_calls_total.clone(),
        );

        let active_alerts = Family::<AlertLabels, Gauge<i64>>::default();
        registry.register(
            "vellum_active_alerts",
            "Currently active unexpired alert pins by severity",
            active_alerts.clone(),
        );

        // Initialize alert severity series to 0 so dashboards always see both series.
        active_alerts
            .get_or_create(&AlertLabels {
                severity: AlertSeverity::Warn.as_str().to_owned(),
            })
            .set(0);
        active_alerts
            .get_or_create(&AlertLabels {
                severity: AlertSeverity::Critical.as_str().to_owned(),
            })
            .set(0);

        Self {
            registry,
            device_battery_volts,
            device_rssi_dbm,
            device_last_seen_timestamp_seconds,
            device_wakes_total,
            screen_render_duration_seconds,
            screen_render_errors_total,
            webhook_requests_total,
            mcp_tool_calls_total,
            active_alerts,
        }
    }

    pub fn set_active_alert_counts(&self, warn: i64, critical: i64) {
        self.active_alerts
            .get_or_create(&AlertLabels {
                severity: AlertSeverity::Warn.as_str().to_owned(),
            })
            .set(warn);
        self.active_alerts
            .get_or_create(&AlertLabels {
                severity: AlertSeverity::Critical.as_str().to_owned(),
            })
            .set(critical);
    }

    pub fn encode_text(&self) -> String {
        let mut buf = String::new();
        let _ = encode(&mut buf, &self.registry);
        buf
    }
}

/// Dedicated internal `/metrics` router (bound exclusively on `VELLUM_METRICS_BIND_ADDR`).
pub fn metrics_router(metrics: Arc<Metrics>) -> Router {
    Router::new()
        .route("/metrics", get(handle_metrics))
        .with_state(metrics)
}

async fn handle_metrics(State(metrics): State<Arc<Metrics>>) -> impl IntoResponse {
    (
        [(
            CONTENT_TYPE,
            "application/openmetrics-text; version=1.0.0; charset=utf-8",
        )],
        metrics.encode_text(),
    )
}
