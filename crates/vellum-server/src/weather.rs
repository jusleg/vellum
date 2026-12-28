use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use vellum_core::types::{BitDepth, RenderTarget};
use vellum_core::{DEFAULT_HEIGHT, DEFAULT_WIDTH};
use vellum_store::compute_content_hash;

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
    state: &AppState,
    client: &reqwest::Client,
    cfg: &WeatherConfig,
) -> anyhow::Result<()> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m,surface_pressure&hourly=temperature_2m,precipitation_probability&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&forecast_days=5&timezone=auto",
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

    let Some(screen) = state.store.get_screen_by_slug("weather")? else {
        return Ok(());
    };
    let content_hash = compute_content_hash(
        screen.kind,
        screen.preset_name.as_deref(),
        &screen.definition_json,
        &data_json,
        screen.dither,
        screen.bit_depth,
    );
    let updated = state
        .store
        .apply_webhook_push("weather", &data_json, &content_hash, now)?;
    let preview_target = RenderTarget {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        bit_depth: BitDepth::One,
        dither: updated.screen.dither,
    };
    let _ = state.ensure_screen_png(&updated.screen, preview_target, now, true)?;
    tracing::info!(location = %cfg.location_name, "updated weather screen from Open-Meteo");
    Ok(())
}

#[derive(Debug, Deserialize)]
struct OpenMeteoResponse {
    #[serde(default)]
    timezone_abbreviation: Option<String>,
    current: OpenMeteoCurrent,
    hourly: OpenMeteoHourly,
    daily: OpenMeteoDaily,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrent {
    temperature_2m: f32,
    apparent_temperature: f32,
    relative_humidity_2m: f32,
    weather_code: u16,
    wind_speed_10m: f32,
    surface_pressure: f32,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoHourly {
    time: Vec<String>,
    temperature_2m: Vec<f32>,
    precipitation_probability: Vec<f32>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoDaily {
    time: Vec<String>,
    weather_code: Vec<u16>,
    temperature_2m_max: Vec<f32>,
    temperature_2m_min: Vec<f32>,
    precipitation_probability_max: Vec<u8>,
}

fn map_open_meteo_to_preset(resp: &OpenMeteoResponse, cfg: &WeatherConfig) -> serde_json::Value {
    let (glyph, condition) = wmo_code_to_glyph_and_label(resp.current.weather_code);
    let today_hi = resp
        .daily
        .temperature_2m_max
        .first()
        .copied()
        .unwrap_or(resp.current.temperature_2m);
    let today_lo = resp
        .daily
        .temperature_2m_min
        .first()
        .copied()
        .unwrap_or(resp.current.temperature_2m);

    let hourly_temps: Vec<f32> = resp
        .hourly
        .temperature_2m
        .iter()
        .take(12)
        .copied()
        .collect();
    let hourly_precip: Vec<f32> = resp
        .hourly
        .precipitation_probability
        .iter()
        .take(12)
        .copied()
        .collect();
    let hourly_labels: Vec<String> = resp
        .hourly
        .time
        .iter()
        .take(12)
        .map(|t| {
            t.split('T')
                .nth(1)
                .unwrap_or(t)
                .chars()
                .take(2)
                .collect::<String>()
                + "h"
        })
        .collect();

    let forecast: Vec<serde_json::Value> = resp
        .daily
        .time
        .iter()
        .take(5)
        .enumerate()
        .map(|(i, day)| {
            let code = resp.daily.weather_code.get(i).copied().unwrap_or(0);
            let (d_glyph, _) = wmo_code_to_glyph_and_label(code);
            let lo = resp.daily.temperature_2m_min.get(i).copied().unwrap_or(0.0);
            let hi = resp.daily.temperature_2m_max.get(i).copied().unwrap_or(0.0);
            let precip = resp
                .daily
                .precipitation_probability_max
                .get(i)
                .copied()
                .unwrap_or(0);
            let short = day.get(5..10).unwrap_or(day).replace('-', "/");
            json!({
                "label": short,
                "glyph": d_glyph,
                "precip_pct": precip,
                "low": lo,
                "high": hi,
                "low_label": format!("{:.0}°C", lo),
                "high_label": format!("{:.0}°C", hi),
            })
        })
        .collect();

    json!({
        "location": cfg.location_name,
        "timezone": resp.timezone_abbreviation.as_deref().unwrap_or("UTC"),
        "unit": "°C",
        "current": {
            "glyph": glyph,
            "temp": format!("{:.0}°C", resp.current.temperature_2m),
            "condition": condition,
            "feels_like": format!("{:.0}°C", resp.current.apparent_temperature),
            "high": format!("{:.0}°C", today_hi),
            "low": format!("{:.0}°C", today_lo),
            "wind": format!("{:.0} km/h", resp.current.wind_speed_10m),
            "humidity": format!("{:.0}%", resp.current.relative_humidity_2m),
            "pressure": format!("{:.0} hPa", resp.current.surface_pressure),
        },
        "hourly": {
            "temps": hourly_temps,
            "precip_pct": hourly_precip,
            "labels": hourly_labels,
        },
        "forecast": forecast,
        "updated_at": Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
    })
}

fn wmo_code_to_glyph_and_label(code: u16) -> (&'static str, &'static str) {
    match code {
        0 => ("sun", "Clear Sky"),
        1..=2 => ("partly", "Partly Cloudy"),
        3 => ("cloud", "Overcast"),
        45 | 48 => ("fog", "Fog"),
        51..=67 | 80..=82 => ("rain", "Rain"),
        71..=77 | 85..=86 => ("snow", "Snow"),
        95..=99 => ("storm", "Thunderstorm"),
        _ => ("cloud", "Cloudy"),
    }
}
