use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CoreError {
    #[error("invalid slug '{0}': must match ^[a-z0-9][a-z0-9-]{{0,63}}$")]
    InvalidSlug(String),

    #[error("invalid screen filename '{0}': must match ^[a-f0-9]{{16,64}}\\.png$")]
    InvalidScreenFilename(String),

    #[error("invalid canvas dimensions {width}x{height}: each axis must be in {min}..={max}")]
    InvalidDimensions {
        width: u32,
        height: u32,
        min: u32,
        max: u32,
    },

    #[error("canvas area {width}x{height} ({pixels} px) exceeds maximum {max_pixels} pixels")]
    CanvasAreaTooLarge {
        width: u32,
        height: u32,
        pixels: u64,
        max_pixels: u64,
    },

    #[error("invalid bit depth {0}: only 1 or 2 bits per pixel are supported")]
    InvalidBitDepth(u8),

    #[error("invalid time window ({start:?}, {end:?}): {reason}")]
    InvalidTimeWindow {
        start: Option<u8>,
        end: Option<u8>,
        reason: &'static str,
    },

    #[error("invalid DSL document: {0}")]
    InvalidDsl(String),
}
