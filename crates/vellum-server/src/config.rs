use std::net::SocketAddr;
use std::path::PathBuf;

use vellum_core::{DEFAULT_CRITICAL_BATTERY_VOLTS, DEFAULT_LOW_BATTERY_VOLTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    Oidc,
    None,
}

#[derive(Debug, Clone)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub allowed_groups: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WeatherConfig {
    pub latitude: f64,
    pub longitude: f64,
    pub location_name: String,
    pub poll_minutes: u64,
    pub source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
    pub metrics_bind_addr: SocketAddr,
    pub public_base_url: String,
    pub device_base_url: String,
    pub data_dir: PathBuf,
    pub timezone: String,
    pub allow_device_setup: bool,
    pub low_battery_volts: f64,
    pub critical_battery_volts: f64,
    pub auth_mode: AuthMode,
    pub oidc: Option<OidcConfig>,
    pub weather: Option<WeatherConfig>,
}

impl ServerConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let bind_addr: SocketAddr = env_or("VELLUM_BIND_ADDR", "0.0.0.0:2300").parse()?;
        let metrics_bind_addr: SocketAddr =
            env_or("VELLUM_METRICS_BIND_ADDR", "127.0.0.1:9102").parse()?;
        let public_base_url =
            trim_trailing_slash(&env_or("VELLUM_PUBLIC_BASE_URL", "http://localhost:2300"));
        let device_base_url = std::env::var("VELLUM_DEVICE_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| trim_trailing_slash(&v))
            .unwrap_or_else(|| public_base_url.clone());
        let data_dir = PathBuf::from(env_or("VELLUM_DATA_DIR", "./data"));
        let timezone = env_or("VELLUM_TIMEZONE", "UTC");
        let allow_device_setup = env_bool("VELLUM_ALLOW_DEVICE_SETUP", false);
        let low_battery_volts = env_f64("VELLUM_LOW_BATTERY_VOLTS", DEFAULT_LOW_BATTERY_VOLTS);
        let critical_battery_volts = env_f64(
            "VELLUM_CRITICAL_BATTERY_VOLTS",
            DEFAULT_CRITICAL_BATTERY_VOLTS,
        );

        let auth_mode = match env_or("VELLUM_AUTH_MODE", "oidc")
            .to_ascii_lowercase()
            .as_str()
        {
            "none" => AuthMode::None,
            "oidc" => AuthMode::Oidc,
            other => anyhow::bail!("invalid VELLUM_AUTH_MODE '{other}': expected 'oidc' or 'none'"),
        };

        // Fail closed if `VELLUM_AUTH_MODE=none` is configured on a non-loopback listener
        // unless the operator explicitly opts in via `VELLUM_ALLOW_UNSAFE_NO_AUTH_BIND=true`.
        if auth_mode == AuthMode::None
            && !bind_addr.ip().is_loopback()
            && !env_bool("VELLUM_ALLOW_UNSAFE_NO_AUTH_BIND", false)
        {
            anyhow::bail!(
                "refusing to start with VELLUM_AUTH_MODE=none on non-loopback VELLUM_BIND_ADDR ({bind_addr}); bind to 127.0.0.1:2300 or set VELLUM_ALLOW_UNSAFE_NO_AUTH_BIND=true"
            );
        }

        let oidc = if auth_mode == AuthMode::Oidc {
            let issuer_url = std::env::var("OIDC_ISSUER_URL")
                .ok()
                .map(|v| trim_trailing_slash(&v))
                .filter(|v| !v.is_empty());
            let client_id = std::env::var("OIDC_CLIENT_ID")
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty());
            match (issuer_url, client_id) {
                (Some(issuer_url), Some(client_id)) => {
                    let client_secret = std::env::var("OIDC_CLIENT_SECRET")
                        .ok()
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty());
                    let allowed_groups = std::env::var("OIDC_ALLOWED_GROUPS")
                        .ok()
                        .map(|raw| {
                            raw.split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(OidcConfig {
                        issuer_url,
                        client_id,
                        client_secret,
                        allowed_groups,
                    })
                }
                _ => None,
            }
        } else {
            None
        };

        let weather = match (
            std::env::var("WEATHER_LATITUDE")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && (-90.0..=90.0).contains(v)),
            std::env::var("WEATHER_LONGITUDE")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && (-180.0..=180.0).contains(v)),
        ) {
            (Some(latitude), Some(longitude)) => Some(WeatherConfig {
                latitude,
                longitude,
                source: std::env::var("WEATHER_SOURCE")
                    .ok()
                    .filter(|v| !v.is_empty()),
                location_name: env_or("WEATHER_LOCATION_NAME", "Local Weather"),
                poll_minutes: std::env::var("WEATHER_POLL_MINUTES")
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(30)
                    .clamp(5, 1_440),
            }),
            _ => None,
        };

        if let Some(name) = weather.as_ref().and_then(|w| w.source.as_deref()) {
            vellum_core::bindings::validate_source_name(name)?;
        }
        Ok(Self {
            bind_addr,
            metrics_bind_addr,
            public_base_url,
            device_base_url,
            data_dir,
            timezone,
            allow_device_setup,
            low_battery_volts,
            critical_battery_volts,
            auth_mode,
            oidc,
            weather,
        })
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("vellum.db")
    }

    pub fn screens_dir(&self) -> PathBuf {
        self.data_dir.join("screens")
    }

    pub fn cookie_secure(&self) -> bool {
        self.public_base_url.starts_with("https://")
    }

    pub fn oidc_callback_url(&self) -> String {
        format!("{}/auth/callback", self.public_base_url)
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn env_bool(key: &str, default: bool) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(default)
}

fn env_f64(key: &str, default: f64) -> f64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn trim_trailing_slash(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}
