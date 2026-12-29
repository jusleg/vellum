use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use vellum_core::types::RenderTarget;
use vellum_core::{DEFAULT_HEIGHT, DEFAULT_WIDTH};

use crate::config::WeatherConfig;
use crate::state::AppState;

/// Spawns a background Open-Meteo poller that updates the built-in `weather` screen
/// in place without appending revision history.
pub fn spawn_weather_poller(
    state: Arc<AppState>,
    cfg: WeatherConfig,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("vellum-weather-poller/0.1")
            .build()
        {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Open-Meteo HTTP client");
                return;
            }
        };

        let mut interval = tokio::time::interval(Duration::from_secs(cfg.poll_minutes * 60));
        loop {
            interval.tick().await;
            if let Err(err) = poll_once(&state, &client, &cfg).await {
                tracing::warn!(error = %err, "Open-Meteo weather poll failed");
            }
        }
    })
}

async fn poll_once(
    state: &Arc<AppState>,
    client: &reqwest::Client,
    cfg: &WeatherConfig,
) -> anyhow::Result<()> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m,surface_pressure,is_day&hourly=temperature_2m,precipitation_probability,uv_index&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&forecast_days=5&timezone=auto",
        cfg.latitude, cfg.longitude
    );

    let resp: OpenMeteoResponse = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let payload = map_open_meteo_to_preset(&resp, cfg);
    let data_json = serde_json::to_string(&payload)?;
    let now = Utc::now();

    // An optional named output works independently of the starter screen.
    if let Some(name) = &cfg.source
        && let Err(err) = state.with_store(|store| store.push_source(name, &payload, None, now))
    {
        tracing::warn!(source=%name,error=%err,"could not update weather source");
    }

    // Atomically verify & update only if "weather" is still the built-in weather preset.
    let Some(updated) = state.with_store(|store| {
        store.apply_webhook_push_if_preset("weather", "weather", &data_json, now)
    })?
    else {
        return Ok(());
    };
    let preview_target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: updated.screen.bit_depth,
        dither: updated.screen.dither,
    };
    let _ = state
        .ensure_screen_png_async(updated.screen, preview_target, now, true)
        .await?;
    tracing::info!(location = %cfg.location_name, "updated weather screen from Open-Meteo");
    Ok(())
}

#[derive(Debug, Deserialize)]
struct OpenMeteoResponse {
    #[serde(default)]
    timezone_abbreviation: Option<String>,
    #[serde(default)]
    current_units: Option<OpenMeteoCurrentUnits>,
    current: OpenMeteoCurrent,
    hourly: OpenMeteoHourly,
    daily: OpenMeteoDaily,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrentUnits {
    #[serde(default)]
    temperature_2m: Option<String>,
    #[serde(default)]
    wind_speed_10m: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrent {
    #[serde(default)]
    time: Option<String>,
    temperature_2m: f32,
    apparent_temperature: f32,
    relative_humidity_2m: f32,
    weather_code: u16,
    wind_speed_10m: f32,
    surface_pressure: f32,
    #[serde(default)]
    is_day: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoHourly {
    time: Vec<String>,
    temperature_2m: Vec<Option<f32>>,
    #[serde(default)]
    precipitation_probability: Vec<Option<f32>>,
    #[serde(default)]
    uv_index: Vec<Option<f32>>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoDaily {
    time: Vec<String>,
    weather_code: Vec<Option<u16>>,
    temperature_2m_max: Vec<Option<f32>>,
    temperature_2m_min: Vec<Option<f32>>,
    #[serde(default)]
    precipitation_probability_max: Vec<Option<u8>>,
}

/// Maps Open-Meteo forecast JSON into the exact schema consumed by `vellum_render::presets::weather`.
/// Slices `hourly` to the next 12 hours starting from `current.time` (device/location local hour)
/// instead of midnight index 0.
fn map_open_meteo_to_preset(resp: &OpenMeteoResponse, cfg: &WeatherConfig) -> serde_json::Value {
    let temp_unit = resp
        .current_units
        .as_ref()
        .and_then(|u| u.temperature_2m.as_deref())
        .unwrap_or("°C");
    let wind_unit = resp
        .current_units
        .as_ref()
        .and_then(|u| u.wind_speed_10m.as_deref())
        .unwrap_or("km/h");

    // Locate the current local hour inside `hourly.time` (e.g. "2026-06-15T14:15" -> "2026-06-15T14").
    let start_idx = resp
        .current
        .time
        .as_deref()
        .and_then(|cur_t| {
            let hour_prefix = cur_t.get(..13)?;
            resp.hourly
                .time
                .iter()
                .position(|slot| slot.starts_with(hour_prefix))
        })
        .unwrap_or(0);

    let mut hourly_times = Vec::with_capacity(12);
    let mut hourly_temps = Vec::with_capacity(12);
    let mut hourly_precip = Vec::with_capacity(12);
    for idx in start_idx..resp.hourly.time.len() {
        if hourly_temps.len() >= 12 {
            break;
        }
        if let Some(temp) = resp.hourly.temperature_2m.get(idx).copied().flatten() {
            hourly_times.push(resp.hourly.time[idx].clone());
            hourly_temps.push(temp);
            let precip = resp
                .hourly
                .precipitation_probability
                .get(idx)
                .copied()
                .flatten()
                .unwrap_or(0.0);
            hourly_precip.push(precip);
        }
    }

    let daily_count = resp
        .daily
        .time
        .len()
        .min(resp.daily.temperature_2m_max.len())
        .min(resp.daily.temperature_2m_min.len())
        .min(5);
    let mut daily_times = Vec::with_capacity(daily_count);
    let mut daily_codes = Vec::with_capacity(daily_count);
    let mut daily_max = Vec::with_capacity(daily_count);
    let mut daily_min = Vec::with_capacity(daily_count);
    let mut daily_precip = Vec::with_capacity(daily_count);
    for i in 0..daily_count {
        let Some(hi) = resp.daily.temperature_2m_max[i] else {
            continue;
        };
        let Some(lo) = resp.daily.temperature_2m_min[i] else {
            continue;
        };
        daily_times.push(resp.daily.time[i].clone());
        daily_codes.push(
            resp.daily
                .weather_code
                .get(i)
                .copied()
                .flatten()
                .unwrap_or(0),
        );
        daily_max.push(hi);
        daily_min.push(lo);
        daily_precip.push(
            resp.daily
                .precipitation_probability_max
                .get(i)
                .copied()
                .flatten()
                .unwrap_or(0),
        );
    }

    let current_uv = resp.hourly.uv_index.get(start_idx).copied().flatten();

    let mut current_obj = json!({
        "time": resp.current.time,
        "temperature_2m": resp.current.temperature_2m,
        "apparent_temperature": resp.current.apparent_temperature,
        "relative_humidity_2m": resp.current.relative_humidity_2m,
        "weather_code": resp.current.weather_code,
        "wind_speed_10m": resp.current.wind_speed_10m,
        "surface_pressure": resp.current.surface_pressure,
        "is_day": resp.current.is_day.unwrap_or(1),
    });
    if let Some(uv) = current_uv
        && let Some(map) = current_obj.as_object_mut()
    {
        map.insert("uv_index".to_owned(), json!(uv));
    }

    json!({
        "location": cfg.location_name,
        "timezone_abbreviation": resp.timezone_abbreviation.as_deref().unwrap_or("UTC"),
        "temp_unit": temp_unit,
        "current_units": {
            "temperature_2m": temp_unit,
            "wind_speed_10m": wind_unit,
        },
        "current": current_obj,
        "hourly": {
            "time": hourly_times,
            "temperature_2m": hourly_temps,
            "precipitation_probability": hourly_precip,
        },
        "daily": {
            "time": daily_times,
            "weather_code": daily_codes,
            "temperature_2m_max": daily_max,
            "temperature_2m_min": daily_min,
            "precipitation_probability_max": daily_precip,
        },
        "updated_at": resp.current.time,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vellum_core::dsl::Block;
    use vellum_render::Renderer;
    use vellum_render::presets::build_preset_doc;

    #[test]
    fn open_meteo_poller_payload_matches_weather_preset_schema() {
        let mut hourly_times = Vec::new();
        let mut hourly_temps = Vec::new();
        let mut hourly_precip = Vec::new();
        for h in 0..36 {
            let day = if h < 24 { "2026-06-15" } else { "2026-06-16" };
            hourly_times.push(format!("{day}T{:02}:00", h % 24));
            hourly_temps.push(Some(10.0 + h as f32));
            hourly_precip.push(if h == 15 {
                None
            } else {
                Some((h * 3 % 100) as f32)
            });
        }

        let sample = json!({
            "timezone_abbreviation": "EDT",
            "current_units": {
                "temperature_2m": "°C",
                "wind_speed_10m": "km/h"
            },
            "current": {
                "time": "2026-06-15T14:15",
                "temperature_2m": 19.4,
                "apparent_temperature": 18.1,
                "relative_humidity_2m": 54.0,
                "weather_code": 61,
                "wind_speed_10m": 14.2,
                "surface_pressure": 1012.3,
                "is_day": 1
            },
            "hourly": {
                "time": hourly_times,
                "temperature_2m": hourly_temps,
                "precipitation_probability": hourly_precip
            },
            "daily": {
                "time": ["2026-06-15", "2026-06-16", "2026-06-17", "2026-06-18", "2026-06-19"],
                "weather_code": [61, 0, 2, 3, 95],
                "temperature_2m_max": [21.5, 24.0, 23.0, 20.0, 18.0],
                "temperature_2m_min": [12.0, 13.5, 14.0, 11.0, 10.5],
                "precipitation_probability_max": [70, 10, 20, null, 85]
            }
        });

        let parsed: OpenMeteoResponse =
            serde_json::from_value(sample).expect("deserialize Open-Meteo response");
        let cfg = WeatherConfig {
            latitude: 45.5,
            longitude: -73.5,
            location_name: "MONTREAL".to_owned(),
            poll_minutes: 30,
            source: None,
        };
        let mapped = map_open_meteo_to_preset(&parsed, &cfg);
        let target = RenderTarget::default();
        let doc = build_preset_doc("weather", &mapped, target).expect("build weather preset doc");

        // Verify real polled values are wired through (no 68°F fallback!).
        let Block::Rows { children, .. } = &doc.body else {
            panic!("expected Rows body");
        };
        let Block::Columns {
            children: top_cols, ..
        } = &children[0]
        else {
            panic!("expected top Columns");
        };
        let Block::WeatherHero {
            temp,
            feels_like,
            high,
            low,
            ..
        } = &top_cols[0]
        else {
            panic!("expected WeatherHero");
        };
        assert_eq!(temp, "19°C");
        assert_eq!(feels_like.as_deref(), Some("18°C"));
        assert_eq!(high.as_deref(), Some("22°C"));
        assert_eq!(low.as_deref(), Some("12°C"));

        let Block::Sparkline {
            values,
            labels,
            unit,
            ..
        } = &top_cols[1]
        else {
            panic!("expected Sparkline");
        };
        assert_eq!(unit.as_deref(), Some("°C"));
        assert_eq!(values.len(), 12);
        // Sliced from 14:00 (index 14 -> temp 24.0), NOT midnight 00:00!
        assert_eq!(labels.first().map(String::as_str), Some("14h"));
        assert!((values[0] - 24.0).abs() < 0.01);

        let Block::ForecastStrip { days } = &children[1] else {
            panic!("expected ForecastStrip");
        };
        assert_eq!(days.len(), 5);
        assert_eq!(days[0].high_label, "22°C");
        assert_eq!(days[4].precip_pct, Some(85));

        // End-to-end PNG render must succeed cleanly.
        let renderer = Renderer::new();
        let png = renderer
            .render_preset("weather", &mapped, target)
            .expect("render mapped Open-Meteo preset");
        assert!(!png.bytes.is_empty());
    }
}
