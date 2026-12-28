//! Luminance quantization, e-ink dithering (Atkinson, Floyd-Steinberg, Ordered
//! Bayer 4x4, Threshold), and packed 1-bit / 2-bit grayscale PNG encoding.

use vellum_core::types::{BitDepth, DitherMode};

use crate::error::RenderError;

const BAYER_4X4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Converts an opaque premultiplied RGBA buffer (e.g. from `tiny-skia` on a
/// white background) into Rec.709 grayscale luminance `[0..=255]`.
pub fn rgba_opaque_to_luma(rgba: &[u8]) -> Vec<u8> {
    let mut luma = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.as_chunks::<4>().0 {
        // Rec.709 integer weights: 54 + 183 + 19 = 256.
        let y = ((54u32 * px[0] as u32 + 183u32 * px[1] as u32 + 19u32 * px[2] as u32) >> 8) as u8;
        luma.push(y);
    }
    luma
}

/// Converts a straight (non-premultiplied) RGBA buffer composited over white
/// into Rec.709 grayscale luminance `[0..=255]`.
pub fn rgba_straight_over_white_to_luma(rgba: &[u8]) -> Vec<u8> {
    let mut luma = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3] as u32;
        let inv_a = 255 - a;
        let r = (px[0] as u32 * a + 255 * inv_a) / 255;
        let g = (px[1] as u32 * a + 255 * inv_a) / 255;
        let b = (px[2] as u32 * a + 255 * inv_a) / 255;
        let y = ((54 * r + 183 * g + 19 * b) >> 8) as u8;
        luma.push(y);
    }
    luma
}

/// Quantizes and dithers a grayscale luminance plane into palette indices:
/// - `BitDepth::One`: `0` (black) or `1` (white)
/// - `BitDepth::Two`: `0` (black), `1` (dark gray), `2` (light gray), `3` (white)
pub fn dither_luma(
    luma: &[u8],
    width: u32,
    height: u32,
    mode: DitherMode,
    bit_depth: BitDepth,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    debug_assert_eq!(luma.len(), w * h);

    match mode {
        DitherMode::Threshold => luma.iter().map(|&v| quantize_u8(v, bit_depth)).collect(),
        DitherMode::Ordered => dither_ordered(luma, w, h, bit_depth),
        DitherMode::FloydSteinberg => dither_floyd_steinberg(luma, w, h, bit_depth),
        DitherMode::Atkinson => dither_atkinson(luma, w, h, bit_depth),
    }
}

#[inline]
fn quantize_u8(v: u8, bit_depth: BitDepth) -> u8 {
    match bit_depth {
        BitDepth::One => u8::from(v >= 128),
        BitDepth::Two => {
            // Thresholds at 43, 128, 213 map evenly onto {0, 85, 170, 255}.
            if v < 43 {
                0
            } else if v < 128 {
                1
            } else if v < 213 {
                2
            } else {
                3
            }
        }
    }
}

#[inline]
fn quantize_f32(v: f32, bit_depth: BitDepth) -> (u8, f32) {
    let clamped = v.clamp(0.0, 255.0);
    match bit_depth {
        BitDepth::One => {
            if clamped >= 128.0 {
                (1, 255.0)
            } else {
                (0, 0.0)
            }
        }
        BitDepth::Two => {
            let idx = (clamped / 85.0).round().clamp(0.0, 3.0) as u8;
            (idx, idx as f32 * 85.0)
        }
    }
}

fn dither_ordered(luma: &[u8], w: usize, h: usize, bit_depth: BitDepth) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    let step = match bit_depth {
        BitDepth::One => 255.0_f32,
        BitDepth::Two => 85.0_f32,
    };

    for y in 0..h {
        let row_off = y * w;
        let bayer_row = &BAYER_4X4[y & 3];
        for x in 0..w {
            let v = luma[row_off + x] as f32;
            let threshold_offset = ((bayer_row[x & 3] as f32 + 0.5) / 16.0 - 0.5) * step;
            let (idx, _) = quantize_f32(v + threshold_offset, bit_depth);
            out[row_off + x] = idx;
        }
    }
    out
}

fn dither_floyd_steinberg(luma: &[u8], w: usize, h: usize, bit_depth: BitDepth) -> Vec<u8> {
    let mut buf: Vec<f32> = luma.iter().map(|&v| v as f32).collect();
    let mut out = vec![0u8; w * h];

    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let idx = row + x;
            let old = buf[idx];
            let (q_level, new_val) = quantize_f32(old, bit_depth);
            out[idx] = q_level;
            let err = old - new_val;

            if x + 1 < w {
                buf[idx + 1] += err * (7.0 / 16.0);
            }
            if y + 1 < h {
                let next_row = (y + 1) * w;
                if x > 0 {
                    buf[next_row + x - 1] += err * (3.0 / 16.0);
                }
                buf[next_row + x] += err * (5.0 / 16.0);
                if x + 1 < w {
                    buf[next_row + x + 1] += err * (1.0 / 16.0);
                }
            }
        }
    }
    out
}

fn dither_atkinson(luma: &[u8], w: usize, h: usize, bit_depth: BitDepth) -> Vec<u8> {
    let mut buf: Vec<f32> = luma.iter().map(|&v| v as f32).collect();
    let mut out = vec![0u8; w * h];

    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let idx = row + x;
            let old = buf[idx];
            let (q_level, new_val) = quantize_f32(old, bit_depth);
            out[idx] = q_level;
            // Atkinson diffuses 6/8 of the quantization error for crisp e-ink contrast.
            let e = (old - new_val) * (1.0 / 8.0);

            if x + 1 < w {
                buf[idx + 1] += e;
            }
            if x + 2 < w {
                buf[idx + 2] += e;
            }
            if y + 1 < h {
                let r1 = (y + 1) * w;
                if x > 0 {
                    buf[r1 + x - 1] += e;
                }
                buf[r1 + x] += e;
                if x + 1 < w {
                    buf[r1 + x + 1] += e;
                }
            }
            if y + 2 < h {
                buf[(y + 2) * w + x] += e;
            }
        }
    }
    out
}

/// Packs quantized pixel levels (`0..=1` for 1-bit, `0..=3` for 2-bit) and
/// encodes a `png::ColorType::Grayscale` PNG at the requested bit depth.
pub fn encode_grayscale_png(
    levels: &[u8],
    width: u32,
    height: u32,
    bit_depth: BitDepth,
) -> Result<Vec<u8>, RenderError> {
    let w = width as usize;
    let h = height as usize;
    if levels.len() != w * h {
        return Err(RenderError::PngEncode(format!(
            "buffer length {} does not match {}x{}",
            levels.len(),
            width,
            height
        )));
    }

    let (png_depth, packed) = match bit_depth {
        BitDepth::One => {
            let stride = w.div_ceil(8);
            let mut packed = vec![0u8; stride * h];
            for y in 0..h {
                let src_row = &levels[y * w..(y + 1) * w];
                let dst_row = &mut packed[y * stride..(y + 1) * stride];
                for (x, &px) in src_row.iter().enumerate() {
                    if (px & 1) != 0 {
                        dst_row[x >> 3] |= 1 << (7 - (x & 7));
                    }
                }
            }
            (png::BitDepth::One, packed)
        }
        BitDepth::Two => {
            let stride = w.div_ceil(4);
            let mut packed = vec![0u8; stride * h];
            for y in 0..h {
                let src_row = &levels[y * w..(y + 1) * w];
                let dst_row = &mut packed[y * stride..(y + 1) * stride];
                for (x, &px) in src_row.iter().enumerate() {
                    let shift = 6 - 2 * (x & 3);
                    dst_row[x >> 2] |= (px & 0b11) << shift;
                }
            }
            (png::BitDepth::Two, packed)
        }
    };

    let mut out = Vec::with_capacity(packed.len() / 2 + 128);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png_depth);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RenderError::PngEncode(e.to_string()))?;
        writer
            .write_image_data(&packed)
            .map_err(|e| RenderError::PngEncode(e.to_string()))?;
    }
    Ok(out)
}
