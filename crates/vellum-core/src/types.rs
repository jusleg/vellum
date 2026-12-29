use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MAX_CANVAS_DIM, MAX_CANVAS_PIXELS, MIN_CANVAS_DIM};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[repr(u8)]
pub enum BitDepth {
    #[default]
    #[serde(rename = "1")]
    One = 1,
    #[serde(rename = "2")]
    Two = 2,
}

impl BitDepth {
    pub fn from_u8(v: u8) -> Result<Self, CoreError> {
        match v {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            other => Err(CoreError::InvalidBitDepth(other)),
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DitherMode {
    #[default]
    Atkinson,
    FloydSteinberg,
    Ordered,
    Threshold,
}

impl DitherMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Atkinson => "atkinson",
            Self::FloydSteinberg => "floyd_steinberg",
            Self::Ordered => "ordered",
            Self::Threshold => "threshold",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "atkinson" => Some(Self::Atkinson),
            "floyd_steinberg" => Some(Self::FloydSteinberg),
            "ordered" => Some(Self::Ordered),
            "threshold" => Some(Self::Threshold),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenKind {
    Dsl,
    Svg,
    Image,
    Preset,
}

impl ScreenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dsl => "dsl",
            Self::Svg => "svg",
            Self::Image => "image",
            Self::Preset => "preset",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dsl" => Some(Self::Dsl),
            "svg" => Some(Self::Svg),
            "image" => Some(Self::Image),
            "preset" => Some(Self::Preset),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionAuthor {
    Ui,
    Mcp,
    System,
}

impl RevisionAuthor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Mcp => "mcp",
            Self::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ui" => Some(Self::Ui),
            "mcp" => Some(Self::Mcp),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

/// Alert severity with explicit numeric ordering (`Critical` = 2 > `Warn` = 1).
/// Never order by SQLite textual value (`'warn' > 'critical'` alphabetically).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Warn = 1,
    Critical = 2,
}

impl AlertSeverity {
    pub fn rank(self) -> u8 {
        self as u8
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "warn" => Some(Self::Warn),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenScope {
    Mcp,
    Webhook,
    Source,
    Admin,
}

/// Granular permission scopes for MCP OAuth 2.1 access tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpScope {
    #[serde(rename = "mcp:read")]
    Read,
    #[serde(rename = "mcp:write")]
    Write,
    #[serde(rename = "mcp:alerts")]
    Alerts,
    #[serde(rename = "mcp:playlists")]
    Playlists,
    #[serde(rename = "mcp:delete")]
    Delete,
}

impl McpScope {
    pub const ALL: &'static [McpScope] = &[
        McpScope::Read,
        McpScope::Write,
        McpScope::Alerts,
        McpScope::Playlists,
        McpScope::Delete,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "mcp:read",
            Self::Write => "mcp:write",
            Self::Alerts => "mcp:alerts",
            Self::Playlists => "mcp:playlists",
            Self::Delete => "mcp:delete",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "mcp:read" => Some(Self::Read),
            "mcp:write" => Some(Self::Write),
            "mcp:alerts" => Some(Self::Alerts),
            "mcp:playlists" => Some(Self::Playlists),
            "mcp:delete" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Read sources, screens, previews, playlists & device health",
            Self::Write => "Create/update sources and screens, push data & roll back revisions",
            Self::Alerts => "Pin and clear priority outage alerts",
            Self::Playlists => "Edit device playlists, time windows & quiet hours",
            Self::Delete => "Delete screens and unused sources (destructive)",
        }
    }

    pub fn is_destructive(self) -> bool {
        matches!(self, Self::Delete)
    }
}

impl TokenScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Webhook => "webhook",
            Self::Source => "source",
            Self::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "mcp" => Some(Self::Mcp),
            "webhook" => Some(Self::Webhook),
            "source" => Some(Self::Source),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RenderTarget {
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub dither: DitherMode,
}

impl Default for RenderTarget {
    fn default() -> Self {
        Self {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            bit_depth: BitDepth::One,
            dither: DitherMode::Threshold,
        }
    }
}

impl RenderTarget {
    pub fn new(
        width: u32,
        height: u32,
        bit_depth: BitDepth,
        dither: DitherMode,
    ) -> Result<Self, CoreError> {
        validate_dimensions(width, height)?;
        Ok(Self {
            width,
            height,
            bit_depth,
            dither,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub mac: String,
    pub name: String,
    pub friendly_id: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub timezone: Option<String>,
    pub default_refresh_secs: u32,
    pub quiet_start_hour: Option<u8>,
    pub quiet_end_hour: Option<u8>,
    pub quiet_refresh_secs: u32,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub kind: ScreenKind,
    pub preset_name: Option<String>,
    pub definition_json: String,
    pub data_json: String,
    pub auto_alert: bool,
    pub dither: DitherMode,
    pub bit_depth: BitDepth,
    pub current_revision: i64,
    pub content_hash: String,
    pub rendered_hash: Option<String>,
    pub rendered_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenRevision {
    pub id: String,
    pub screen_id: String,
    pub revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ScreenKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dither: Option<DitherMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<BitDepth>,
    pub definition_json: String,
    pub data_json: String,
    pub author: RevisionAuthor,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlaylistItem {
    pub id: String,
    pub playlist_id: String,
    pub screen_id: String,
    pub position: i64,
    pub enabled: bool,
    pub start_hour: Option<u8>,
    pub end_hour: Option<u8>,
    /// 7-bit mask: Mon = 1 << 0 .. Sun = 1 << 6 (0x7F = every day).
    pub days_mask: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AlertPin {
    pub id: String,
    pub device_id: Option<String>,
    pub key: String,
    pub title: String,
    pub message: String,
    pub severity: AlertSeverity,
    pub screen_id: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub cleared_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceTelemetrySample {
    pub id: String,
    pub device_id: String,
    pub battery_voltage: Option<f64>,
    pub rssi: Option<i32>,
    pub fw_version: Option<String>,
    pub screen_id: Option<String>,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRecord {
    pub id: String,
    pub name: String,
    pub scope: TokenScope,
    pub screen_slug: Option<String>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

pub fn validate_dimensions(width: u32, height: u32) -> Result<(), CoreError> {
    if !(MIN_CANVAS_DIM..=MAX_CANVAS_DIM).contains(&width)
        || !(MIN_CANVAS_DIM..=MAX_CANVAS_DIM).contains(&height)
    {
        return Err(CoreError::InvalidDimensions {
            width,
            height,
            min: MIN_CANVAS_DIM,
            max: MAX_CANVAS_DIM,
        });
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > MAX_CANVAS_PIXELS {
        return Err(CoreError::CanvasAreaTooLarge {
            width,
            height,
            pixels,
            max_pixels: MAX_CANVAS_PIXELS,
        });
    }
    Ok(())
}

/// Validates a screen slug against `^[a-z0-9][a-z0-9-]{0,63}$`.
pub fn validate_slug(slug: &str) -> Result<(), CoreError> {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(CoreError::InvalidSlug(slug.to_owned()));
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return Err(CoreError::InvalidSlug(slug.to_owned()));
    }
    if !bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(CoreError::InvalidSlug(slug.to_owned()));
    }
    Ok(())
}

/// Validates a `/screens/:filename` segment strictly against `^[a-f0-9]{16,64}\.png$` (`INV-SEC-02`).
pub fn validate_screen_filename(filename: &str) -> Result<(), CoreError> {
    let Some(stem) = filename.strip_suffix(".png") else {
        return Err(CoreError::InvalidScreenFilename(filename.to_owned()));
    };
    if !(16..=64).contains(&stem.len())
        || !stem.bytes().all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9'))
    {
        return Err(CoreError::InvalidScreenFilename(filename.to_owned()));
    }
    Ok(())
}

/// Normalizes a device MAC address to uppercase colon-separated form if valid,
/// trimming whitespace.
pub fn normalize_mac(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_validation_rejects_traversal_and_bad_hex() {
        assert!(validate_screen_filename("0123456789abcdef.png").is_ok());
        assert!(validate_screen_filename(&format!("{}.png", "a".repeat(64))).is_ok());

        for bad in [
            "../0123456789abcdef.png",
            "0123456789abcdef.png/..",
            "0123456789abcde.png",
            "0123456789ABCDEF.png",
            "0123456789abcdef.svg",
            "foo/0123456789abcdef.png",
            "",
        ] {
            assert!(
                validate_screen_filename(bad).is_err(),
                "expected invalid filename: {bad}"
            );
        }
    }

    #[test]
    fn severity_rank_places_critical_above_warn() {
        assert!(AlertSeverity::Critical > AlertSeverity::Warn);
        assert_eq!(AlertSeverity::Critical.rank(), 2);
        assert_eq!(AlertSeverity::Warn.rank(), 1);
    }
}
