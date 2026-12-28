use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::types::{BitDepth, DitherMode};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenDoc {
    #[serde(default = "default_version")]
    pub version: u32,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default = "default_dither")]
    pub dither: DitherMode,
    #[serde(default)]
    pub bit_depth: BitDepth,
    #[serde(default)]
    pub header: Option<HeaderSpec>,
    pub body: Block,
    #[serde(default)]
    pub footer: Option<String>,
}

fn default_version() -> u32 {
    1
}

fn default_dither() -> DitherMode {
    DitherMode::Threshold
}

impl ScreenDoc {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.version != 1 {
            return Err(CoreError::InvalidDsl(format!(
                "unsupported DSL version {}",
                self.version
            )));
        }
        if self.title.trim().is_empty() {
            return Err(CoreError::InvalidDsl("title must not be empty".to_owned()));
        }
        self.body.validate(0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeaderSpec {
    #[serde(default)]
    pub eyebrow: Option<String>,
    pub headline: String,
    #[serde(default)]
    pub inverted: bool,
    #[serde(default)]
    pub badges: Vec<BadgeSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BadgeSpec {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub inverted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Columns {
        #[serde(default)]
        weights: Vec<f32>,
        #[serde(default)]
        divider: bool,
        #[serde(default)]
        gap: Option<f32>,
        children: Vec<Block>,
    },
    Rows {
        #[serde(default)]
        weights: Vec<f32>,
        #[serde(default)]
        divider: bool,
        #[serde(default)]
        gap: Option<f32>,
        children: Vec<Block>,
    },
    Grid {
        columns: usize,
        #[serde(default)]
        gap: Option<f32>,
        children: Vec<Block>,
    },
    StatusList {
        #[serde(default)]
        title: Option<String>,
        items: Vec<StatusItem>,
    },
    HostCard {
        title: String,
        #[serde(default)]
        meta: Option<String>,
        metrics: Vec<HostMetric>,
    },
    BarChart {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        unit: Option<String>,
        items: Vec<BarItem>,
    },
    Sparkline {
        #[serde(default)]
        title: Option<String>,
        values: Vec<f32>,
        #[serde(default)]
        secondary_bars: Vec<f32>,
        #[serde(default)]
        labels: Vec<String>,
        #[serde(default)]
        unit: Option<String>,
    },
    ForecastStrip {
        days: Vec<ForecastDay>,
    },
    MetricBanner {
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        value: String,
        #[serde(default)]
        unit: Option<String>,
    },
    BriefCard {
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        bullets: Vec<String>,
        #[serde(default)]
        paragraphs: Vec<String>,
        #[serde(default)]
        inverted: bool,
    },
    WeatherHero {
        glyph: WeatherGlyph,
        temp: String,
        condition: String,
        #[serde(default)]
        feels_like: Option<String>,
        #[serde(default)]
        high: Option<String>,
        #[serde(default)]
        low: Option<String>,
        #[serde(default)]
        telemetry: Vec<TelemetryCell>,
    },
}

const MAX_NESTING_DEPTH: usize = 8;

impl Block {
    fn validate(&self, depth: usize) -> Result<(), CoreError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(CoreError::InvalidDsl(
                "block nesting depth exceeded maximum of 8".to_owned(),
            ));
        }
        match self {
            Block::Columns {
                weights, children, ..
            }
            | Block::Rows {
                weights, children, ..
            } => {
                if children.is_empty() {
                    return Err(CoreError::InvalidDsl(
                        "layout container must have at least one child".to_owned(),
                    ));
                }
                if !weights.is_empty() && weights.len() != children.len() {
                    return Err(CoreError::InvalidDsl(format!(
                        "weights length ({}) must match children length ({})",
                        weights.len(),
                        children.len()
                    )));
                }
                if weights.iter().any(|w| !w.is_finite() || *w <= 0.0) {
                    return Err(CoreError::InvalidDsl(
                        "all layout weights must be positive finite numbers".to_owned(),
                    ));
                }
                for child in children {
                    child.validate(depth + 1)?;
                }
            }
            Block::Grid {
                columns, children, ..
            } => {
                if *columns == 0 || *columns > 12 {
                    return Err(CoreError::InvalidDsl(
                        "grid columns must be in 1..=12".to_owned(),
                    ));
                }
                if children.is_empty() {
                    return Err(CoreError::InvalidDsl(
                        "grid must have at least one child".to_owned(),
                    ));
                }
                for child in children {
                    child.validate(depth + 1)?;
                }
            }
            Block::Sparkline { values, .. } if values.iter().any(|v| !v.is_finite()) => {
                return Err(CoreError::InvalidDsl(
                    "sparkline values must be finite".to_owned(),
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusItem {
    pub label: String,
    pub up: bool,
    #[serde(default)]
    pub beats: Vec<bool>,
    #[serde(default)]
    pub ping_ms: Option<u32>,
    #[serde(default)]
    pub uptime_pct: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostMetric {
    pub label: String,
    pub pct: f32,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarItem {
    pub label: String,
    #[serde(default)]
    pub tag: Option<String>,
    pub value: f32,
    pub display_value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForecastDay {
    pub label: String,
    pub glyph: WeatherGlyph,
    #[serde(default)]
    pub precip_pct: Option<u8>,
    pub low: f32,
    pub high: f32,
    pub low_label: String,
    pub high_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryCell {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherGlyph {
    Sun,
    Moon,
    Partly,
    Cloud,
    Fog,
    Rain,
    Snow,
    Storm,
}
