//! Built-in Vellum screen presets (`homelab-command`, `infra-containers`,
//! `weather`, `alert-pin`) plus the ephemeral empty-playlist fallback screen.
//!
//! All fallback placeholders are strictly generic (zero personal domains, IPs,
//! or homelab identifiers).

use serde_json::Value;
use vellum_core::dsl::{
    BadgeSpec, BarItem, Block, ForecastDay, HeaderSpec, HostMetric, ScreenDoc, StatusItem,
    TelemetryCell, WeatherGlyph,
};
use vellum_core::types::{AlertPin, AlertSeverity, RenderTarget};

use crate::error::RenderError;

pub const PRESET_HOMELAB_COMMAND: &str = "homelab-command";
pub const PRESET_INFRA_CONTAINERS: &str = "infra-containers";
pub const PRESET_WEATHER: &str = "weather";
pub const PRESET_ALERT_PIN: &str = "alert-pin";

/// Compiles a built-in preset name + JSON payload into a `ScreenDoc` adapted
/// to the target canvas orientation.
pub fn build_preset_doc(
    preset_name: &str,
    data: &Value,
    target: RenderTarget,
) -> Result<ScreenDoc, RenderError> {
    match preset_name {
        PRESET_HOMELAB_COMMAND => Ok(build_homelab_command(data, target)),
        PRESET_INFRA_CONTAINERS => Ok(build_infra_containers(data, target)),
        PRESET_WEATHER => Ok(build_weather(data, target)),
        PRESET_ALERT_PIN => Ok(build_alert_pin_from_json(data, target)),
        other => Err(RenderError::UnknownPreset(other.to_owned())),
    }
}

/// Builds a high-contrast inverted alert screen from a domain `AlertPin`.
pub fn build_alert_pin_doc(alert: &AlertPin, target: RenderTarget) -> ScreenDoc {
    let sev_label = match alert.severity {
        AlertSeverity::Critical => "CRITICAL",
        AlertSeverity::Warn => "WARNING",
    };
    let scope = match &alert.device_id {
        Some(_) => "DEVICE",
        None => "GLOBAL",
    };
    let expires = match alert.expires_at {
        Some(ts) => ts.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => "MANUAL CLEAR".to_owned(),
    };
    let created = alert.created_at.format("%Y-%m-%d %H:%M UTC").to_string();

    let bullets = vec![
        format!("Alert key: {}", alert.key),
        format!("Triggered: {created}"),
        format!("Expires: {expires}"),
        "Playlist rotation is paused until this alert is cleared or expires.".to_owned(),
    ];

    ScreenDoc {
        version: 1,
        title: alert.title.clone(),
        subtitle: Some(sev_label.to_owned()),
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some(format!("{sev_label} ALERT OVERRIDE")),
            headline: alert.title.clone(),
            inverted: true,
            badges: vec![
                BadgeSpec {
                    value: sev_label.to_owned(),
                    label: "SEVERITY".to_owned(),
                    inverted: true,
                },
                BadgeSpec {
                    value: scope.to_owned(),
                    label: "SCOPE".to_owned(),
                    inverted: false,
                },
            ],
        }),
        body: Block::Rows {
            weights: vec![0.26, 0.74],
            divider: false,
            gap: Some(12.0),
            children: vec![
                Block::MetricBanner {
                    title: format!("{sev_label} INCIDENT ACTIVE"),
                    subtitle: Some(format!("KEY: {}", alert.key)),
                    value: "5m".to_owned(),
                    unit: Some("POLL".to_owned()),
                },
                Block::BriefCard {
                    title: "Incident Summary".to_owned(),
                    subtitle: Some("Automatic recovery clears this screen".to_owned()),
                    bullets,
                    paragraphs: vec![alert.message.clone()],
                    inverted: false,
                },
            ],
        },
        footer: Some(format!("VELLUM ALERT PIN · {} · {}", alert.key, created)),
    }
}

/// Ephemeral built-in fallback screen when a device has zero enabled playlist items.
pub fn build_empty_fallback_doc(target: RenderTarget) -> ScreenDoc {
    ScreenDoc {
        version: 1,
        title: "Vellum".to_owned(),
        subtitle: None,
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some("VELLUM DISPLAY SERVER".to_owned()),
            headline: "NO ACTIVE SCREENS".to_owned(),
            inverted: false,
            badges: vec![BadgeSpec {
                value: "IDLE".to_owned(),
                label: "PLAYLIST".to_owned(),
                inverted: true,
            }],
        }),
        body: Block::BriefCard {
            title: "Playlist Ready".to_owned(),
            subtitle: Some(
                "Zero enabled screens are currently scheduled for this device".to_owned(),
            ),
            bullets: vec![
                "Create or enable a screen in the Admin UI or via the MCP server.".to_owned(),
                "Assign at least one enabled screen to this device's playlist.".to_owned(),
                "This display will automatically switch on its next scheduled wake.".to_owned(),
            ],
            paragraphs: vec![
                "Your e-ink display is authenticated and checking in normally.".to_owned(),
            ],
            inverted: false,
        },
        footer: Some("VELLUM · EPHEMERAL FALLBACK".to_owned()),
    }
}

fn build_alert_pin_from_json(data: &Value, target: RenderTarget) -> ScreenDoc {
    let severity_str = str_field(data, "severity").unwrap_or("critical");
    let severity = if severity_str.eq_ignore_ascii_case("warn")
        || severity_str.eq_ignore_ascii_case("warning")
    {
        AlertSeverity::Warn
    } else {
        AlertSeverity::Critical
    };
    let sev_label = match severity {
        AlertSeverity::Critical => "CRITICAL",
        AlertSeverity::Warn => "WARNING",
    };

    let title = str_field(data, "title")
        .unwrap_or("SERVICE OUTAGE DETECTED")
        .to_owned();
    let message = str_field(data, "message")
        .unwrap_or("One or more monitored services failed health checks.")
        .to_owned();
    let key = str_field(data, "key").unwrap_or("webhook:alert").to_owned();
    let scope = str_field(data, "scope").unwrap_or("GLOBAL").to_owned();
    let triggered = str_field(data, "triggered_at")
        .or_else(|| str_field(data, "created_at"))
        .unwrap_or("2026-01-15 08:30 UTC")
        .to_owned();
    let expires = str_field(data, "expires_at")
        .unwrap_or("UNTIL CLEARED")
        .to_owned();

    let mut bullets: Vec<String> = data
        .get("bullets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    if bullets.is_empty() {
        bullets = vec![
            format!("Alert key: {key}"),
            format!("Triggered: {triggered}"),
            format!("Expires: {expires}"),
        ];
    }

    ScreenDoc {
        version: 1,
        title: title.clone(),
        subtitle: Some(sev_label.to_owned()),
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some(format!("{sev_label} ALERT OVERRIDE")),
            headline: title,
            inverted: true,
            badges: vec![
                BadgeSpec {
                    value: sev_label.to_owned(),
                    label: "SEVERITY".to_owned(),
                    inverted: true,
                },
                BadgeSpec {
                    value: scope,
                    label: "SCOPE".to_owned(),
                    inverted: false,
                },
            ],
        }),
        body: Block::Rows {
            weights: vec![0.26, 0.74],
            divider: false,
            gap: Some(12.0),
            children: vec![
                Block::MetricBanner {
                    title: format!("{sev_label} INCIDENT ACTIVE"),
                    subtitle: Some(format!("KEY: {key}")),
                    value: "5m".to_owned(),
                    unit: Some("POLL".to_owned()),
                },
                Block::BriefCard {
                    title: "Incident Details".to_owned(),
                    subtitle: Some("Automatic recovery clears this pin".to_owned()),
                    bullets,
                    paragraphs: vec![message],
                    inverted: false,
                },
            ],
        },
        footer: Some(format!("VELLUM ALERT · {key} · {triggered}")),
    }
}

fn build_homelab_command(data: &Value, target: RenderTarget) -> ScreenDoc {
    let services = parse_services(data);
    let hosts = parse_hosts(data, 2);

    let derived_down = services.iter().filter(|s| !s.up).count() as u64;
    let down_count = data
        .get("down_count")
        .and_then(Value::as_u64)
        .unwrap_or(derived_down);

    let up_count = services.iter().filter(|s| s.up).count();
    let total_svcs = services.len();

    let eyebrow = str_field(data, "eyebrow")
        .unwrap_or("HOMELAB COMMAND")
        .to_owned();
    let headline = str_field(data, "headline")
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if down_count > 0 {
                format!("{down_count} SERVICE DEGRADED")
            } else {
                "ALL SYSTEMS NOMINAL".to_owned()
            }
        });

    let mut badges = parse_badges(data);
    if badges.is_empty() {
        badges.push(BadgeSpec {
            value: format!("{up_count}/{total_svcs}"),
            label: "SERVICES".to_owned(),
            inverted: true,
        });
        if let Some(ctrs) = data
            .get("summary")
            .and_then(|s| s.get("containers"))
            .and_then(Value::as_u64)
            .or_else(|| data.get("containers").and_then(Value::as_u64))
        {
            badges.push(BadgeSpec {
                value: ctrs.to_string(),
                label: "CTRS".to_owned(),
                inverted: false,
            });
        }
        badges.push(BadgeSpec {
            value: hosts.len().to_string(),
            label: "NODES".to_owned(),
            inverted: false,
        });
    }

    let status_block = Block::StatusList {
        title: Some("CORE SERVICES".to_owned()),
        items: services,
    };

    let host_blocks: Vec<Block> = hosts
        .into_iter()
        .map(|(title, meta, metrics)| Block::HostCard {
            title,
            meta,
            metrics,
        })
        .collect();

    let right_col = if host_blocks.len() == 1 {
        host_blocks.into_iter().next().unwrap()
    } else {
        Block::Rows {
            weights: vec![1.0; host_blocks.len()],
            divider: false,
            gap: Some(10.0),
            children: host_blocks,
        }
    };

    let is_portrait = target.height > target.width;
    let body = if is_portrait {
        Block::Rows {
            weights: vec![0.52, 0.48],
            divider: true,
            gap: Some(14.0),
            children: vec![status_block, right_col],
        }
    } else {
        Block::Columns {
            weights: vec![1.38, 1.0],
            divider: true,
            gap: Some(16.0),
            children: vec![status_block, right_col],
        }
    };

    let updated = str_field(data, "updated_at").unwrap_or("SYNCED · 15M CADENCE");
    let footer_meta = str_field(data, "footer")
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "STATUS: {} · {}",
                if down_count == 0 {
                    "NOMINAL"
                } else {
                    "DEGRADED"
                },
                updated
            )
        });

    ScreenDoc {
        version: 1,
        title: str_field(data, "title")
            .unwrap_or("Homelab Command")
            .to_owned(),
        subtitle: None,
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some(eyebrow),
            headline,
            inverted: down_count > 0,
            badges,
        }),
        body,
        footer: Some(footer_meta),
    }
}

fn build_infra_containers(data: &Value, target: RenderTarget) -> ScreenDoc {
    let hosts = parse_hosts(data, 3);
    let containers = parse_containers(data);

    let eyebrow = str_field(data, "eyebrow")
        .unwrap_or("INFRASTRUCTURE")
        .to_owned();
    let headline = str_field(data, "headline")
        .unwrap_or("HOSTS & CONTAINERS")
        .to_owned();

    let mut badges = parse_badges(data);
    if badges.is_empty() {
        badges.push(BadgeSpec {
            value: hosts.len().to_string(),
            label: "HOSTS".to_owned(),
            inverted: true,
        });
        badges.push(BadgeSpec {
            value: containers.len().to_string(),
            label: "TOP CTRS".to_owned(),
            inverted: false,
        });
    }

    let host_cards: Vec<Block> = hosts
        .into_iter()
        .map(|(title, meta, metrics)| Block::HostCard {
            title,
            meta,
            metrics,
        })
        .collect();

    let unit = str_field(data, "unit").unwrap_or("MiB RAM").to_owned();
    let bar_chart = Block::BarChart {
        title: Some("TOP CONTAINERS".to_owned()),
        unit: Some(unit),
        items: containers,
    };

    let is_portrait = target.height > target.width;
    let host_strip = if is_portrait {
        Block::Rows {
            weights: vec![1.0; host_cards.len()],
            divider: false,
            gap: Some(8.0),
            children: host_cards,
        }
    } else {
        Block::Columns {
            weights: vec![1.0; host_cards.len()],
            divider: false,
            gap: Some(10.0),
            children: host_cards,
        }
    };

    let body = Block::Rows {
        weights: if is_portrait {
            vec![0.44, 0.56]
        } else {
            vec![0.35, 0.65]
        },
        divider: true,
        gap: Some(12.0),
        children: vec![host_strip, bar_chart],
    };

    let updated = str_field(data, "updated_at").unwrap_or("METRICS SNAPSHOT");

    ScreenDoc {
        version: 1,
        title: str_field(data, "title")
            .unwrap_or("Infrastructure & Containers")
            .to_owned(),
        subtitle: None,
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some(eyebrow),
            headline,
            inverted: false,
            badges,
        }),
        body,
        footer: Some(format!("CLUSTER TELEMETRY · {updated}")),
    }
}

fn build_weather(data: &Value, target: RenderTarget) -> ScreenDoc {
    let unit = str_field(data, "temp_unit")
        .or_else(|| {
            data.get("current_units")
                .and_then(|u| u.get("temperature_2m"))
                .and_then(Value::as_str)
        })
        .unwrap_or("°F");

    let location = str_field(data, "location")
        .or_else(|| str_field(data, "city"))
        .unwrap_or("EXAMPLE CITY")
        .to_owned();

    // Parse current weather (supports both Open-Meteo `current` object and flat keys).
    let cur = data.get("current").unwrap_or(data);
    let temp_num = num_field(cur, "temperature_2m")
        .or_else(|| num_field(cur, "temp"))
        .unwrap_or(68.0);
    let feels_num = num_field(cur, "apparent_temperature")
        .or_else(|| num_field(cur, "feels_like"))
        .unwrap_or(66.0);
    let is_day = cur
        .get("is_day")
        .and_then(Value::as_u64)
        .map(|v| v != 0)
        .unwrap_or(true);

    let (wmo_glyph, wmo_cond) = cur
        .get("weather_code")
        .and_then(Value::as_u64)
        .map(|code| wmo_code_to_glyph(code as u16, is_day))
        .unwrap_or((WeatherGlyph::Partly, "Partly Cloudy"));

    let glyph = str_field(cur, "glyph")
        .and_then(parse_glyph_name)
        .unwrap_or(wmo_glyph);
    let condition = str_field(cur, "condition").unwrap_or(wmo_cond).to_owned();

    let wind_str = str_field(cur, "wind")
        .map(str::to_owned)
        .or_else(|| {
            num_field(cur, "wind_speed_10m").map(|w| {
                let wu = data
                    .get("current_units")
                    .and_then(|u| u.get("wind_speed_10m"))
                    .and_then(Value::as_str)
                    .unwrap_or("mph");
                format!("{w:.0} {wu}")
            })
        })
        .unwrap_or_else(|| "8 mph".to_owned());

    let humidity_str = str_field(cur, "humidity")
        .map(str::to_owned)
        .or_else(|| num_field(cur, "relative_humidity_2m").map(|h| format!("{h:.0}%")))
        .unwrap_or_else(|| "48%".to_owned());

    let uv_str = str_field(cur, "uv_index")
        .map(str::to_owned)
        .or_else(|| num_field(cur, "uv_index").map(|v| format!("{v:.1}")))
        .unwrap_or_else(|| "—".to_owned());

    let pressure_str = str_field(cur, "pressure")
        .map(str::to_owned)
        .or_else(|| num_field(cur, "surface_pressure").map(|p| format!("{p:.0} hPa")))
        .unwrap_or_else(|| "1016 hPa".to_owned());

    let (hourly_vals, hourly_precip, hourly_labels) = parse_hourly(data);
    let forecast_days = parse_forecast(data, unit);

    let today_hi = forecast_days
        .first()
        .map(|d| d.high_label.clone())
        .unwrap_or_else(|| format!("{:.0}{unit}", temp_num + 6.0));
    let today_lo = forecast_days
        .first()
        .map(|d| d.low_label.clone())
        .unwrap_or_else(|| format!("{:.0}{unit}", temp_num - 11.0));

    let hero = Block::WeatherHero {
        glyph,
        temp: format!("{:.0}{unit}", temp_num),
        condition,
        feels_like: Some(format!("{:.0}{unit}", feels_num)),
        high: Some(today_hi),
        low: Some(today_lo),
        telemetry: vec![
            TelemetryCell {
                label: "WIND".to_owned(),
                value: wind_str,
            },
            TelemetryCell {
                label: "HUMIDITY".to_owned(),
                value: humidity_str,
            },
            TelemetryCell {
                label: "UV INDEX".to_owned(),
                value: uv_str,
            },
            TelemetryCell {
                label: "PRESSURE".to_owned(),
                value: pressure_str,
            },
        ],
    };

    let sparkline = Block::Sparkline {
        title: Some("NEXT 12 HOURS".to_owned()),
        values: hourly_vals,
        secondary_bars: hourly_precip,
        labels: hourly_labels,
        unit: Some(unit.to_owned()),
    };

    let strip = Block::ForecastStrip {
        days: forecast_days,
    };

    let is_portrait = target.height > target.width;
    let body = if is_portrait {
        Block::Rows {
            weights: vec![0.38, 0.30, 0.32],
            divider: true,
            gap: Some(12.0),
            children: vec![hero, sparkline, strip],
        }
    } else {
        Block::Rows {
            weights: vec![0.54, 0.46],
            divider: true,
            gap: Some(12.0),
            children: vec![
                Block::Columns {
                    weights: vec![1.22, 1.0],
                    divider: true,
                    gap: Some(14.0),
                    children: vec![hero, sparkline],
                },
                strip,
            ],
        }
    };

    let updated = str_field(data, "updated_at")
        .or_else(|| str_field(cur, "time"))
        .unwrap_or("08:00 LOCAL");
    let tz = str_field(data, "timezone_abbreviation").unwrap_or("LOCAL");

    let mut badges = parse_badges(data);
    if badges.is_empty() {
        badges.push(BadgeSpec {
            value: tz.to_owned(),
            label: "ZONE".to_owned(),
            inverted: false,
        });
    }

    ScreenDoc {
        version: 1,
        title: format!("Weather — {location}"),
        subtitle: None,
        dither: target.dither,
        bit_depth: target.bit_depth,
        header: Some(HeaderSpec {
            eyebrow: Some("WEATHER FORECAST".to_owned()),
            headline: location,
            inverted: false,
            badges,
        }),
        body,
        footer: Some(format!("OPEN-METEO · UPDATED {updated}")),
    }
}

fn parse_badges(data: &Value) -> Vec<BadgeSpec> {
    data.get("badges")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    let value = b.get("value")?.as_str()?.to_owned();
                    let label = b.get("label")?.as_str()?.to_owned();
                    let inverted = b.get("inverted").and_then(Value::as_bool).unwrap_or(false);
                    Some(BadgeSpec {
                        value,
                        label,
                        inverted,
                    })
                })
                .take(4)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_services(data: &Value) -> Vec<StatusItem> {
    if let Some(arr) = data.get("services").and_then(Value::as_array)
        && !arr.is_empty()
    {
        return arr
            .iter()
            .take(32)
            .filter_map(|s| {
                let label = str_field(s, "label")
                    .or_else(|| str_field(s, "name"))?
                    .to_owned();
                let up = s.get("up").and_then(Value::as_bool).unwrap_or(true);
                let beats = s
                    .get("beats")
                    .and_then(Value::as_array)
                    .map(|ba| {
                        ba.iter()
                            .take(48)
                            .map(|v| {
                                v.as_bool()
                                    .unwrap_or_else(|| v.as_u64().map(|n| n > 0).unwrap_or(true))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let ping_ms = s.get("ping_ms").and_then(Value::as_u64).map(|v| v as u32);
                let uptime_pct = num_field(s, "uptime_pct");
                Some(StatusItem {
                    label,
                    up,
                    beats,
                    ping_ms,
                    uptime_pct,
                })
            })
            .collect();
    }

    // Generic neutral defaults when no webhook data has arrived yet.
    vec![
        StatusItem {
            label: "Edge Gateway".to_owned(),
            up: true,
            beats: vec![true; 12],
            ping_ms: Some(4),
            uptime_pct: Some(100.0),
        },
        StatusItem {
            label: "Identity SSO".to_owned(),
            up: true,
            beats: vec![true; 12],
            ping_ms: Some(9),
            uptime_pct: Some(99.98),
        },
        StatusItem {
            label: "Metrics Stack".to_owned(),
            up: true,
            beats: vec![true; 12],
            ping_ms: Some(12),
            uptime_pct: Some(99.95),
        },
        StatusItem {
            label: "Media Server".to_owned(),
            up: true,
            beats: vec![
                true, true, true, true, true, false, true, true, true, true, true, true,
            ],
            ping_ms: Some(18),
            uptime_pct: Some(99.60),
        },
        StatusItem {
            label: "Backup Worker".to_owned(),
            up: true,
            beats: vec![true; 12],
            ping_ms: Some(21),
            uptime_pct: Some(100.0),
        },
    ]
}

fn parse_hosts(
    data: &Value,
    default_count: usize,
) -> Vec<(String, Option<String>, Vec<HostMetric>)> {
    if let Some(arr) = data.get("hosts").and_then(Value::as_array)
        && !arr.is_empty()
    {
        return arr
            .iter()
            .take(16)
            .filter_map(|h| {
                let title = str_field(h, "title")
                    .or_else(|| str_field(h, "name"))?
                    .to_owned();
                let meta = str_field(h, "meta").map(str::to_owned);
                let metrics = if let Some(marr) = h.get("metrics").and_then(Value::as_array) {
                    marr.iter()
                        .take(16)
                        .filter_map(|m| {
                            Some(HostMetric {
                                label: str_field(m, "label")?.to_owned(),
                                pct: num_field(m, "pct")?,
                                value: str_field(m, "value").map(str::to_owned).unwrap_or_else(
                                    || format!("{:.0}%", num_field(m, "pct").unwrap_or(0.0)),
                                ),
                            })
                        })
                        .collect()
                } else {
                    let cpu = num_field(h, "cpu_pct").unwrap_or(0.0);
                    let ram = num_field(h, "ram_pct").unwrap_or(0.0);
                    let dsk = num_field(h, "disk_pct").unwrap_or(0.0);
                    vec![
                        HostMetric {
                            label: "CPU".to_owned(),
                            pct: cpu,
                            value: format!("{cpu:.0}%"),
                        },
                        HostMetric {
                            label: "RAM".to_owned(),
                            pct: ram,
                            value: format!("{ram:.0}%"),
                        },
                        HostMetric {
                            label: "DSK".to_owned(),
                            pct: dsk,
                            value: format!("{dsk:.0}%"),
                        },
                    ]
                };
                Some((title, meta, metrics))
            })
            .collect();
    }

    let defaults = vec![
        (
            "node-01".to_owned(),
            Some("4c · 16G".to_owned()),
            vec![
                HostMetric {
                    label: "CPU".to_owned(),
                    pct: 22.0,
                    value: "22%".to_owned(),
                },
                HostMetric {
                    label: "RAM".to_owned(),
                    pct: 48.0,
                    value: "48%".to_owned(),
                },
                HostMetric {
                    label: "DSK".to_owned(),
                    pct: 37.0,
                    value: "37%".to_owned(),
                },
            ],
        ),
        (
            "node-02".to_owned(),
            Some("8c · 32G".to_owned()),
            vec![
                HostMetric {
                    label: "CPU".to_owned(),
                    pct: 41.0,
                    value: "41%".to_owned(),
                },
                HostMetric {
                    label: "RAM".to_owned(),
                    pct: 64.0,
                    value: "64%".to_owned(),
                },
                HostMetric {
                    label: "DSK".to_owned(),
                    pct: 52.0,
                    value: "52%".to_owned(),
                },
            ],
        ),
        (
            "storage-01".to_owned(),
            Some("4c · 8G".to_owned()),
            vec![
                HostMetric {
                    label: "CPU".to_owned(),
                    pct: 12.0,
                    value: "12%".to_owned(),
                },
                HostMetric {
                    label: "RAM".to_owned(),
                    pct: 31.0,
                    value: "31%".to_owned(),
                },
                HostMetric {
                    label: "DSK".to_owned(),
                    pct: 68.0,
                    value: "68%".to_owned(),
                },
            ],
        ),
    ];
    defaults.into_iter().take(default_count).collect()
}

fn parse_containers(data: &Value) -> Vec<BarItem> {
    if let Some(arr) = data.get("containers").and_then(Value::as_array)
        && !arr.is_empty()
    {
        return arr
            .iter()
            .take(8)
            .filter_map(|c| {
                let label = str_field(c, "label")
                    .or_else(|| str_field(c, "name"))?
                    .to_owned();
                let tag = str_field(c, "tag")
                    .or_else(|| str_field(c, "host"))
                    .map(str::to_owned);
                let value = num_field(c, "value")
                    .or_else(|| num_field(c, "mem_mb"))
                    .or_else(|| num_field(c, "cpu_pct"))
                    .unwrap_or(0.0);
                let display_value = str_field(c, "display_value")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{value:.0}"));
                Some(BarItem {
                    label,
                    tag,
                    value,
                    display_value,
                })
            })
            .collect();
    }

    vec![
        BarItem {
            label: "postgres-main".to_owned(),
            tag: Some("node-02".to_owned()),
            value: 1420.0,
            display_value: "1420M".to_owned(),
        },
        BarItem {
            label: "prometheus".to_owned(),
            tag: Some("node-01".to_owned()),
            value: 980.0,
            display_value: "980M".to_owned(),
        },
        BarItem {
            label: "media-transcode".to_owned(),
            tag: Some("node-02".to_owned()),
            value: 840.0,
            display_value: "840M".to_owned(),
        },
        BarItem {
            label: "home-automation".to_owned(),
            tag: Some("node-01".to_owned()),
            value: 620.0,
            display_value: "620M".to_owned(),
        },
        BarItem {
            label: "object-store".to_owned(),
            tag: Some("storage-01".to_owned()),
            value: 510.0,
            display_value: "510M".to_owned(),
        },
        BarItem {
            label: "reverse-proxy".to_owned(),
            tag: Some("node-01".to_owned()),
            value: 290.0,
            display_value: "290M".to_owned(),
        },
        BarItem {
            label: "oidc-provider".to_owned(),
            tag: Some("node-01".to_owned()),
            value: 185.0,
            display_value: "185M".to_owned(),
        },
        BarItem {
            label: "vellum-server".to_owned(),
            tag: Some("node-01".to_owned()),
            value: 14.0,
            display_value: "14M".to_owned(),
        },
    ]
}

fn parse_hourly(data: &Value) -> (Vec<f32>, Vec<f32>, Vec<String>) {
    if let Some(h) = data.get("hourly") {
        let vals: Vec<f32> = h
            .get("temperature_2m")
            .or_else(|| h.get("values"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_f64)
                    .map(|v| v as f32)
                    .take(12)
                    .collect()
            })
            .unwrap_or_default();
        if !vals.is_empty() {
            let precip: Vec<f32> = h
                .get("precipitation_probability")
                .or_else(|| h.get("precip_pct"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_f64)
                        .map(|v| v as f32)
                        .take(vals.len())
                        .collect()
                })
                .unwrap_or_default();
            let labels: Vec<String> = h
                .get("labels")
                .or_else(|| h.get("time"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .take(vals.len())
                        .map(compact_hour_label)
                        .collect()
                })
                .unwrap_or_default();
            return (vals, precip, labels);
        }
    }

    (
        vec![
            62.0, 64.0, 67.0, 70.0, 72.0, 74.0, 73.0, 71.0, 68.0, 65.0, 62.0, 60.0,
        ],
        vec![
            5.0, 5.0, 10.0, 15.0, 20.0, 35.0, 45.0, 30.0, 15.0, 10.0, 5.0, 5.0,
        ],
        vec![
            "08h", "09h", "10h", "11h", "12h", "13h", "14h", "15h", "16h", "17h", "18h", "19h",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    )
}

fn parse_forecast(data: &Value, unit: &str) -> Vec<ForecastDay> {
    if let Some(d) = data.get("daily") {
        // Open-Meteo columnar format.
        if let (Some(times), Some(highs), Some(lows)) = (
            d.get("time").and_then(Value::as_array),
            d.get("temperature_2m_max").and_then(Value::as_array),
            d.get("temperature_2m_min").and_then(Value::as_array),
        ) {
            let codes = d.get("weather_code").and_then(Value::as_array);
            let precips = d
                .get("precipitation_probability_max")
                .and_then(Value::as_array);
            let count = times.len().min(highs.len()).min(lows.len()).min(5);
            if count > 0 {
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let label = times[i]
                        .as_str()
                        .map(compact_day_label)
                        .unwrap_or_else(|| format!("D{}", i + 1));
                    let hi = highs[i].as_f64().unwrap_or(70.0) as f32;
                    let lo = lows[i].as_f64().unwrap_or(55.0) as f32;
                    let glyph = codes
                        .and_then(|c| c.get(i))
                        .and_then(Value::as_u64)
                        .map(|code| wmo_code_to_glyph(code as u16, true).0)
                        .unwrap_or(WeatherGlyph::Partly);
                    let precip_pct = precips
                        .and_then(|p| p.get(i))
                        .and_then(Value::as_u64)
                        .map(|v| v.min(100) as u8);
                    out.push(ForecastDay {
                        label,
                        glyph,
                        precip_pct,
                        low: lo,
                        high: hi,
                        low_label: format!("{lo:.0}{unit}"),
                        high_label: format!("{hi:.0}{unit}"),
                    });
                }
                return out;
            }
        }

        // Row-oriented array format (`daily: [{ label, glyph, precip_pct, low, high }]`).
        if let Some(arr) = d.as_array()
            && !arr.is_empty()
        {
            let mut out = Vec::new();
            for item in arr.iter().take(5) {
                let label = str_field(item, "label").unwrap_or("DAY").to_owned();
                let glyph = str_field(item, "glyph")
                    .and_then(parse_glyph_name)
                    .unwrap_or(WeatherGlyph::Partly);
                let low = num_field(item, "low").unwrap_or(55.0);
                let high = num_field(item, "high").unwrap_or(70.0);
                let precip_pct = item
                    .get("precip_pct")
                    .and_then(Value::as_u64)
                    .map(|v| v.min(100) as u8);
                out.push(ForecastDay {
                    label,
                    glyph,
                    precip_pct,
                    low,
                    high,
                    low_label: str_field(item, "low_label")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{low:.0}{unit}")),
                    high_label: str_field(item, "high_label")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{high:.0}{unit}")),
                });
            }
            if !out.is_empty() {
                return out;
            }
        }
    }

    vec![
        ForecastDay {
            label: "TODAY".to_owned(),
            glyph: WeatherGlyph::Partly,
            precip_pct: Some(20),
            low: 57.0,
            high: 74.0,
            low_label: format!("57{unit}"),
            high_label: format!("74{unit}"),
        },
        ForecastDay {
            label: "TUE".to_owned(),
            glyph: WeatherGlyph::Sun,
            precip_pct: Some(0),
            low: 59.0,
            high: 78.0,
            low_label: format!("59{unit}"),
            high_label: format!("78{unit}"),
        },
        ForecastDay {
            label: "WED".to_owned(),
            glyph: WeatherGlyph::Rain,
            precip_pct: Some(75),
            low: 54.0,
            high: 66.0,
            low_label: format!("54{unit}"),
            high_label: format!("66{unit}"),
        },
        ForecastDay {
            label: "THU".to_owned(),
            glyph: WeatherGlyph::Cloud,
            precip_pct: Some(30),
            low: 52.0,
            high: 68.0,
            low_label: format!("52{unit}"),
            high_label: format!("68{unit}"),
        },
        ForecastDay {
            label: "FRI".to_owned(),
            glyph: WeatherGlyph::Sun,
            precip_pct: Some(10),
            low: 56.0,
            high: 75.0,
            low_label: format!("56{unit}"),
            high_label: format!("75{unit}"),
        },
    ]
}

fn compact_hour_label(raw: &str) -> String {
    if let Some((_, time_part)) = raw.split_once('T') {
        let hh: String = time_part.chars().take(2).collect();
        if hh.len() == 2 && hh.is_ascii() {
            return format!("{hh}h");
        }
    }
    raw.to_owned()
}

fn compact_day_label(raw: &str) -> String {
    // Pass short labels straight through; format YYYY-MM-DD as MM/DD cleanly without external tz I/O.
    if raw.is_ascii() && raw.len() == 10 && raw.as_bytes()[4] == b'-' && raw.as_bytes()[7] == b'-' {
        return format!("{}/{}", &raw[5..7], &raw[8..10]);
    }
    raw.to_ascii_uppercase()
}

fn wmo_code_to_glyph(code: u16, is_day: bool) -> (WeatherGlyph, &'static str) {
    match code {
        0 => (
            if is_day {
                WeatherGlyph::Sun
            } else {
                WeatherGlyph::Moon
            },
            "Clear Sky",
        ),
        1 | 2 => (WeatherGlyph::Partly, "Partly Cloudy"),
        3 => (WeatherGlyph::Cloud, "Overcast"),
        45 | 48 => (WeatherGlyph::Fog, "Fog"),
        51..=67 | 80..=82 => (WeatherGlyph::Rain, "Rain"),
        71..=77 | 85 | 86 => (WeatherGlyph::Snow, "Snow"),
        95..=99 => (WeatherGlyph::Storm, "Thunderstorm"),
        _ => (WeatherGlyph::Cloud, "Cloudy"),
    }
}

fn parse_glyph_name(s: &str) -> Option<WeatherGlyph> {
    match s.to_ascii_lowercase().as_str() {
        "sun" | "clear" => Some(WeatherGlyph::Sun),
        "moon" | "night" => Some(WeatherGlyph::Moon),
        "partly" | "partly_cloudy" => Some(WeatherGlyph::Partly),
        "cloud" | "cloudy" | "overcast" => Some(WeatherGlyph::Cloud),
        "fog" | "mist" => Some(WeatherGlyph::Fog),
        "rain" | "showers" => Some(WeatherGlyph::Rain),
        "snow" => Some(WeatherGlyph::Snow),
        "storm" | "thunderstorm" => Some(WeatherGlyph::Storm),
        _ => None,
    }
}

fn str_field<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn num_field(val: &Value, key: &str) -> Option<f32> {
    val.get(key).and_then(Value::as_f64).map(|v| v as f32)
}
