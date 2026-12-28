use thiserror::Error;
use vellum_core::error::CoreError;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error(transparent)]
    Core(#[from] CoreError),

    #[error("unsafe or malformed SVG: {0}")]
    UnsafeSvg(String),

    #[error("SVG parse error: {0}")]
    SvgParse(String),

    #[error("image payload too large ({actual} bytes, max {max} bytes)")]
    ImageTooLarge { actual: usize, max: usize },

    #[error("image decode error: {0}")]
    ImageDecode(String),

    #[error("PNG encoding error: {0}")]
    PngEncode(String),

    #[error("unknown preset '{0}'")]
    UnknownPreset(String),

    #[error("invalid preset data: {0}")]
    InvalidPresetData(String),

    #[error("failed to allocate {width}x{height} pixel canvas")]
    CanvasAllocation { width: u32, height: u32 },
}
