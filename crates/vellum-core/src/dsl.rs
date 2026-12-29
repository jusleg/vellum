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

const MAX_NESTING_DEPTH: usize = 8;
const MAX_TOTAL_BLOCKS: usize = 256;
const MAX_CHILDREN_PER_CONTAINER: usize = 32;
const MAX_LIST_ITEMS: usize = 64;
const MAX_SPARKLINE_POINTS: usize = 128;
const MAX_FORECAST_DAYS: usize = 14;
const MAX_BADGES: usize = 12;
const MAX_TELEMETRY_CELLS: usize = 16;
const MAX_BEATS: usize = 64;
const MAX_TEXT_BYTES: usize = 4_096;

fn check_text_len(s: &str, field: &str) -> Result<(), CoreError> {
    if s.len() > MAX_TEXT_BYTES {
        return Err(CoreError::InvalidDsl(format!(
            "{field} exceeds maximum length of {MAX_TEXT_BYTES} bytes"
        )));
    }
    Ok(())
}

fn check_finite(v: f32, field: &str) -> Result<(), CoreError> {
    if !v.is_finite() {
        return Err(CoreError::InvalidDsl(format!("{field} must be finite")));
    }
    Ok(())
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
        check_text_len(&self.title, "title")?;
        if let Some(sub) = &self.subtitle {
            check_text_len(sub, "subtitle")?;
        }
        if let Some(footer) = &self.footer {
            check_text_len(footer, "footer")?;
        }
        if let Some(header) = &self.header {
            check_text_len(&header.headline, "header.headline")?;
            if let Some(eyebrow) = &header.eyebrow {
                check_text_len(eyebrow, "header.eyebrow")?;
            }
            if header.badges.len() > MAX_BADGES {
                return Err(CoreError::InvalidDsl(format!(
                    "header.badges exceeds maximum of {MAX_BADGES}"
                )));
            }
            for badge in &header.badges {
                check_text_len(&badge.value, "badge.value")?;
                check_text_len(&badge.label, "badge.label")?;
            }
        }
        let mut total_blocks = 0usize;
        self.body.validate(0, &mut total_blocks)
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
    #[serde(alias = "metric")]
    MetricBanner {
        #[serde(alias = "label")]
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

impl Block {
    fn validate(&self, depth: usize, total_blocks: &mut usize) -> Result<(), CoreError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(CoreError::InvalidDsl(
                "block nesting depth exceeded maximum of 8".to_owned(),
            ));
        }
        *total_blocks += 1;
        if *total_blocks > MAX_TOTAL_BLOCKS {
            return Err(CoreError::InvalidDsl(format!(
                "block count exceeded maximum of {MAX_TOTAL_BLOCKS}"
            )));
        }
        match self {
            Block::Columns {
                weights,
                gap,
                children,
                ..
            }
            | Block::Rows {
                weights,
                gap,
                children,
                ..
            } => {
                if let Some(g) = gap {
                    check_finite(*g, "layout.gap")?;
                }
                if children.is_empty() {
                    return Err(CoreError::InvalidDsl(
                        "layout container must have at least one child".to_owned(),
                    ));
                }
                if children.len() > MAX_CHILDREN_PER_CONTAINER {
                    return Err(CoreError::InvalidDsl(format!(
                        "layout container exceeds maximum of {MAX_CHILDREN_PER_CONTAINER} children"
                    )));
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
                    child.validate(depth + 1, total_blocks)?;
                }
            }
            Block::Grid {
                columns,
                gap,
                children,
            } => {
                if let Some(g) = gap {
                    check_finite(*g, "grid.gap")?;
                }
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
                if children.len() > MAX_CHILDREN_PER_CONTAINER {
                    return Err(CoreError::InvalidDsl(format!(
                        "grid exceeds maximum of {MAX_CHILDREN_PER_CONTAINER} children"
                    )));
                }
                for child in children {
                    child.validate(depth + 1, total_blocks)?;
                }
            }
            Block::StatusList { title, items } => {
                if let Some(t) = title {
                    check_text_len(t, "status_list.title")?;
                }
                if items.len() > MAX_LIST_ITEMS {
                    return Err(CoreError::InvalidDsl(format!(
                        "status_list.items exceeds maximum of {MAX_LIST_ITEMS}"
                    )));
                }
                for item in items {
                    check_text_len(&item.label, "status_item.label")?;
                    if item.beats.len() > MAX_BEATS {
                        return Err(CoreError::InvalidDsl(format!(
                            "status_item.beats exceeds maximum of {MAX_BEATS}"
                        )));
                    }
                    if let Some(u) = item.uptime_pct {
                        check_finite(u, "status_item.uptime_pct")?;
                    }
                }
            }
            Block::HostCard {
                title,
                meta,
                metrics,
            } => {
                check_text_len(title, "host_card.title")?;
                if let Some(m) = meta {
                    check_text_len(m, "host_card.meta")?;
                }
                if metrics.len() > MAX_LIST_ITEMS {
                    return Err(CoreError::InvalidDsl(format!(
                        "host_card.metrics exceeds maximum of {MAX_LIST_ITEMS}"
                    )));
                }
                for m in metrics {
                    check_text_len(&m.label, "host_metric.label")?;
                    check_text_len(&m.value, "host_metric.value")?;
                    check_finite(m.pct, "host_metric.pct")?;
                }
            }
            Block::BarChart { title, unit, items } => {
                if let Some(t) = title {
                    check_text_len(t, "bar_chart.title")?;
                }
                if let Some(u) = unit {
                    check_text_len(u, "bar_chart.unit")?;
                }
                if items.len() > MAX_LIST_ITEMS {
                    return Err(CoreError::InvalidDsl(format!(
                        "bar_chart.items exceeds maximum of {MAX_LIST_ITEMS}"
                    )));
                }
                for item in items {
                    check_text_len(&item.label, "bar_item.label")?;
                    check_text_len(&item.display_value, "bar_item.display_value")?;
                    if let Some(tag) = &item.tag {
                        check_text_len(tag, "bar_item.tag")?;
                    }
                    check_finite(item.value, "bar_item.value")?;
                }
            }
            Block::Sparkline {
                title,
                values,
                secondary_bars,
                labels,
                unit,
            } => {
                if let Some(t) = title {
                    check_text_len(t, "sparkline.title")?;
                }
                if let Some(u) = unit {
                    check_text_len(u, "sparkline.unit")?;
                }
                if values.len() > MAX_SPARKLINE_POINTS
                    || secondary_bars.len() > MAX_SPARKLINE_POINTS
                    || labels.len() > MAX_SPARKLINE_POINTS
                {
                    return Err(CoreError::InvalidDsl(format!(
                        "sparkline series exceeds maximum of {MAX_SPARKLINE_POINTS} points"
                    )));
                }
                if values.iter().any(|v| !v.is_finite())
                    || secondary_bars.iter().any(|v| !v.is_finite())
                {
                    return Err(CoreError::InvalidDsl(
                        "sparkline values must be finite".to_owned(),
                    ));
                }
                for lbl in labels {
                    check_text_len(lbl, "sparkline.label")?;
                }
            }
            Block::ForecastStrip { days } => {
                if days.len() > MAX_FORECAST_DAYS {
                    return Err(CoreError::InvalidDsl(format!(
                        "forecast_strip.days exceeds maximum of {MAX_FORECAST_DAYS}"
                    )));
                }
                for d in days {
                    check_text_len(&d.label, "forecast_day.label")?;
                    check_text_len(&d.low_label, "forecast_day.low_label")?;
                    check_text_len(&d.high_label, "forecast_day.high_label")?;
                    check_finite(d.low, "forecast_day.low")?;
                    check_finite(d.high, "forecast_day.high")?;
                }
            }
            Block::MetricBanner {
                title,
                subtitle,
                value,
                unit,
            } => {
                check_text_len(title, "metric_banner.title")?;
                check_text_len(value, "metric_banner.value")?;
                if let Some(s) = subtitle {
                    check_text_len(s, "metric_banner.subtitle")?;
                }
                if let Some(u) = unit {
                    check_text_len(u, "metric_banner.unit")?;
                }
            }
            Block::BriefCard {
                title,
                subtitle,
                bullets,
                paragraphs,
                ..
            } => {
                check_text_len(title, "brief_card.title")?;
                if let Some(s) = subtitle {
                    check_text_len(s, "brief_card.subtitle")?;
                }
                if bullets.len() > MAX_LIST_ITEMS || paragraphs.len() > MAX_LIST_ITEMS {
                    return Err(CoreError::InvalidDsl(format!(
                        "brief_card entries exceed maximum of {MAX_LIST_ITEMS}"
                    )));
                }
                for b in bullets {
                    check_text_len(b, "brief_card.bullet")?;
                }
                for p in paragraphs {
                    check_text_len(p, "brief_card.paragraph")?;
                }
            }
            Block::WeatherHero {
                temp,
                condition,
                feels_like,
                high,
                low,
                telemetry,
                ..
            } => {
                check_text_len(temp, "weather_hero.temp")?;
                check_text_len(condition, "weather_hero.condition")?;
                if let Some(f) = feels_like {
                    check_text_len(f, "weather_hero.feels_like")?;
                }
                if let Some(h) = high {
                    check_text_len(h, "weather_hero.high")?;
                }
                if let Some(l) = low {
                    check_text_len(l, "weather_hero.low")?;
                }
                if telemetry.len() > MAX_TELEMETRY_CELLS {
                    return Err(CoreError::InvalidDsl(format!(
                        "weather_hero.telemetry exceeds maximum of {MAX_TELEMETRY_CELLS}"
                    )));
                }
                for cell in telemetry {
                    check_text_len(&cell.label, "telemetry_cell.label")?;
                    check_text_len(&cell.value, "telemetry_cell.value")?;
                }
            }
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
