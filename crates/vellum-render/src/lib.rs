//! Pure-Rust three-mode e-ink renderer:
//! - Mode 1 (`dsl`): Typed `ScreenDoc` -> proportional vector SVG -> rasterized & dithered PNG.
//! - Mode 2 (`svg`): Strict allowlist sanitizer (`INV-SEC-02`) -> `resvg` -> dithered PNG.
//! - Mode 3 (`image`): Size-checked Lanczos3 cover-scale -> luminance -> dithered PNG.
//!
//! Uses exclusively bundled SIL OFL 1.1 fonts (`IBM Plex Sans` & `JetBrains Mono`)
//! via `fontdb::Database::new()` — NEVER system fonts.

pub mod dither;
pub mod dsl_svg;
pub mod error;
pub mod fonts;
pub mod presets;
pub mod sanitizer;

use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

use image::imageops::FilterType;
use resvg::usvg::{ImageHrefResolver, Options, Size, Transform, Tree, fontdb};
use sha2::{Digest, Sha256};
use tiny_skia::{Color, Pixmap};
use vellum_core::dsl::ScreenDoc;
use vellum_core::types::{AlertPin, BitDepth, RenderTarget, validate_dimensions};
pub use vellum_core::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MAX_CANVAS_DIM, MAX_IMAGE_BYTES};

const MAX_DECODED_IMAGE_ALLOC_BYTES: u64 = 32 * 1024 * 1024;

use crate::dither::{
    dither_luma, encode_grayscale_png, rgba_opaque_to_luma, rgba_straight_over_white_to_luma,
};
use crate::error::RenderError;

/// Rendered grayscale PNG output with content hash and render telemetry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPng {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: BitDepth,
    pub render_ms: u64,
}

/// Reusable pure-Rust e-ink renderer holding the pre-loaded bundled `fontdb`.
#[derive(Clone)]
pub struct Renderer {
    fontdb: Arc<fontdb::Database>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    /// Creates a new `Renderer` backed strictly by Vellum's bundled fonts.
    pub fn new() -> Self {
        Self {
            fontdb: fonts::build_bundled_fontdb(),
        }
    }

    /// Exposes the read-only bundled `fontdb` (useful for verification tests).
    pub fn fontdb(&self) -> &fontdb::Database {
        &self.fontdb
    }

    /// Mode 1: Compiles and renders a typed `ScreenDoc` at `(target.width, target.height)`.
    pub fn render_dsl(
        &self,
        doc: &ScreenDoc,
        target: RenderTarget,
    ) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        doc.validate()?;
        let start = Instant::now();
        let svg = dsl_svg::compile_dsl_to_svg(doc, target);
        self.rasterize_svg_inner(&svg, target, start)
    }

    /// Mode 2: Sanitizes untrusted raw SVG (`INV-SEC-02`), scales cleanly to
    /// `(target.width, target.height)`, and encodes a grayscale PNG.
    pub fn render_svg(
        &self,
        raw_svg: &str,
        target: RenderTarget,
    ) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        let start = Instant::now();
        let clean = sanitizer::sanitize_svg(raw_svg)?;
        self.rasterize_svg_inner(&clean, target, start)
    }

    /// Mode 3: Decodes raw PNG/JPEG/WebP bytes (max `MAX_IMAGE_BYTES`), scales with
    /// Lanczos3 to `(target.width, target.height)`, dithers, and encodes grayscale PNG.
    pub fn render_image(
        &self,
        raw_bytes: &[u8],
        target: RenderTarget,
    ) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        if raw_bytes.len() > MAX_IMAGE_BYTES {
            return Err(RenderError::ImageTooLarge {
                actual: raw_bytes.len(),
                max: MAX_IMAGE_BYTES,
            });
        }
        let start = Instant::now();
        let mut reader = image::ImageReader::new(Cursor::new(raw_bytes))
            .with_guessed_format()
            .map_err(|e| RenderError::ImageDecode(e.to_string()))?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_CANVAS_DIM);
        limits.max_image_height = Some(MAX_CANVAS_DIM);
        limits.max_alloc = Some(MAX_DECODED_IMAGE_ALLOC_BYTES);
        reader.limits(limits);

        let decoded = reader
            .decode()
            .map_err(|e| RenderError::ImageDecode(e.to_string()))?;

        let resized = if decoded.width() == target.width && decoded.height() == target.height {
            decoded
        } else {
            cover_crop_then_resize(&decoded, target.width, target.height)
        };

        let rgba = resized.to_rgba8();
        let luma = rgba_straight_over_white_to_luma(rgba.as_raw());
        let levels = dither_luma(
            &luma,
            target.width,
            target.height,
            target.dither,
            target.bit_depth,
        );
        let bytes = encode_grayscale_png(&levels, target.width, target.height, target.bit_depth)?;
        Ok(finish_png(bytes, target, start))
    }

    /// Renders a built-in preset (`homelab-command`, `infra-containers`, `weather`, `alert-pin`).
    pub fn render_preset(
        &self,
        preset_name: &str,
        data_json: &serde_json::Value,
        target: RenderTarget,
    ) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        let doc = presets::build_preset_doc(preset_name, data_json, target)?;
        self.render_dsl(&doc, target)
    }

    /// Renders a high-contrast inverted alert screen for an active `AlertPin`.
    pub fn render_alert_pin(
        &self,
        alert: &AlertPin,
        target: RenderTarget,
    ) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        let doc = presets::build_alert_pin_doc(alert, target);
        self.render_dsl(&doc, target)
    }

    /// Renders the ephemeral built-in fallback screen for empty/zero-enabled playlists.
    pub fn render_empty_fallback(&self, target: RenderTarget) -> Result<RenderedPng, RenderError> {
        validate_dimensions(target.width, target.height)?;
        let doc = presets::build_empty_fallback_doc(target);
        self.render_dsl(&doc, target)
    }

    fn rasterize_svg_inner(
        &self,
        svg: &str,
        target: RenderTarget,
        start: Instant,
    ) -> Result<RenderedPng, RenderError> {
        let mut opts = Options {
            fontdb: Arc::clone(&self.fontdb),
            font_family: fonts::SANS_FAMILY.to_owned(),
            resources_dir: None,
            image_href_resolver: ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..Options::default()
        };
        if let Some(sz) = Size::from_wh(target.width as f32, target.height as f32) {
            opts.default_size = sz;
        }

        let tree = Tree::from_str(svg, &opts).map_err(|e| RenderError::SvgParse(e.to_string()))?;

        let mut pixmap =
            Pixmap::new(target.width, target.height).ok_or(RenderError::CanvasAllocation {
                width: target.width,
                height: target.height,
            })?;
        pixmap.fill(Color::WHITE);

        let tree_sz = tree.size();
        let tw = tree_sz.width().max(1.0);
        let th = tree_sz.height().max(1.0);
        let sx = target.width as f32 / tw;
        let sy = target.height as f32 / th;
        let scale = sx.min(sy);
        let tx = (target.width as f32 - tw * scale) * 0.5;
        let ty = (target.height as f32 - th * scale) * 0.5;
        let transform = Transform::from_translate(tx, ty).pre_scale(scale, scale);

        resvg::render(&tree, transform, &mut pixmap.as_mut());

        let luma = rgba_opaque_to_luma(pixmap.data());
        let levels = dither_luma(
            &luma,
            target.width,
            target.height,
            target.dither,
            target.bit_depth,
        );
        let bytes = encode_grayscale_png(&levels, target.width, target.height, target.bit_depth)?;
        Ok(finish_png(bytes, target, start))
    }
}

/// Cover-crops `img` to match `(dst_w, dst_h)` aspect ratio BEFORE scaling so extreme
/// aspect ratios (e.g. `1x4096`) never allocate gigabyte intermediate buffers as
/// `DynamicImage::resize_to_fill` does.
fn cover_crop_then_resize(
    img: &image::DynamicImage,
    dst_w: u32,
    dst_h: u32,
) -> image::DynamicImage {
    let src_w = img.width().max(1);
    let src_h = img.height().max(1);
    let lhs = u64::from(src_w) * u64::from(dst_h);
    let rhs = u64::from(dst_w) * u64::from(src_h);

    if lhs == rhs {
        return img.resize_exact(dst_w, dst_h, FilterType::Lanczos3);
    }

    let (crop_x, crop_y, crop_w, crop_h) = if lhs > rhs {
        let cw = ((rhs / u64::from(dst_h)) as u32).clamp(1, src_w);
        ((src_w - cw) / 2, 0, cw, src_h)
    } else {
        let ch = ((lhs / u64::from(dst_w)) as u32).clamp(1, src_h);
        (0, (src_h - ch) / 2, src_w, ch)
    };

    img.crop_imm(crop_x, crop_y, crop_w, crop_h)
        .resize_exact(dst_w, dst_h, FilterType::Lanczos3)
}

fn finish_png(bytes: Vec<u8>, target: RenderTarget, start: Instant) -> RenderedPng {
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let render_ms = start.elapsed().as_millis() as u64;
    RenderedPng {
        bytes,
        sha256,
        width: target.width,
        height: target.height,
        bit_depth: target.bit_depth,
        render_ms,
    }
}
