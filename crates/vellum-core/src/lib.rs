//! Shared domain types, E-Ink DSL schema, validation, TRMNL protocol DTOs,
//! and pure I/O-free Smart Scheduler state transitions.

pub mod bindings;
pub mod dsl;
pub mod error;
pub mod protocol;
pub mod scheduler;
pub mod types;
mod templates;

pub const DEFAULT_WIDTH: u32 = 800;
pub const DEFAULT_HEIGHT: u32 = 480;
pub const MIN_CANVAS_DIM: u32 = 64;
pub const MAX_CANVAS_DIM: u32 = 4096;
/// Maximum total pixels per render target (4 Mi pixels; comfortably covers 1872×1404
/// while preventing OOM from extreme 4096×4096 dithering buffers).
pub const MAX_CANVAS_PIXELS: u64 = 4_194_304;

pub const DEFAULT_REFRESH_SECS: u32 = 900;
pub const ALERT_MAX_REFRESH_SECS: u32 = 300;
pub const DEFAULT_QUIET_REFRESH_SECS: u32 = 3600;

pub const DEFAULT_LOW_BATTERY_VOLTS: f64 = 3.45;
pub const DEFAULT_CRITICAL_BATTERY_VOLTS: f64 = 3.30;
pub const BATTERY_RECOVERY_HYSTERESIS_VOLTS: f64 = 0.15;

pub const DAYS_MASK_ALL: u8 = 0x7F;
pub const MAX_WEBHOOK_BYTES: usize = 128 * 1024;
pub const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
