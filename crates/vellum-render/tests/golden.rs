use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::TimeZone;
use vellum_core::dsl::{Block, HeaderSpec, ScreenDoc, TelemetryCell, WeatherGlyph};
use vellum_core::types::{AlertPin, AlertSeverity, BitDepth, DitherMode, RenderTarget};
use vellum_render::fonts::{MONO_FAMILY, SANS_FAMILY};
use vellum_render::presets::{
    PRESET_ALERT_PIN, PRESET_HOMELAB_COMMAND, PRESET_INFRA_CONTAINERS, PRESET_WEATHER,
};
use vellum_render::sanitizer::sanitize_svg;
use vellum_render::{MAX_IMAGE_BYTES, RenderedPng, Renderer};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

fn diff_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| Path::new("."))
        .join("target")
        .join("eink-diff")
}

fn load_fixture_json(name: &str) -> serde_json::Value {
    let path = fixtures_dir().join(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("invalid JSON fixture {}: {e}", path.display()))
}

struct DecodedGray {
    width: u32,
    height: u32,
    color_type: png::ColorType,
    bit_depth: png::BitDepth,
    /// Unpacked luminance values in `[0..=255]` (`width * height`).
    luma: Vec<u8>,
}

fn decode_png_strict(bytes: &[u8]) -> DecodedGray {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("valid PNG header");
    let info = reader.info();
    let width = info.width;
    let height = info.height;
    let color_type = info.color_type;
    let bit_depth = info.bit_depth;

    let mut buf = vec![0u8; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf).expect("valid PNG frame");
    let raw = &buf[..frame.buffer_size()];

    let mut luma = Vec::with_capacity((width * height) as usize);
    match (color_type, bit_depth) {
        (png::ColorType::Grayscale, png::BitDepth::One) => {
            let stride = (width as usize).div_ceil(8);
            for y in 0..height as usize {
                let row = &raw[y * stride..(y + 1) * stride];
                for x in 0..width as usize {
                    let bit = (row[x >> 3] >> (7 - (x & 7))) & 1;
                    luma.push(if bit == 0 { 0 } else { 255 });
                }
            }
        }
        (png::ColorType::Grayscale, png::BitDepth::Two) => {
            let stride = (width as usize).div_ceil(4);
            for y in 0..height as usize {
                let row = &raw[y * stride..(y + 1) * stride];
                for x in 0..width as usize {
                    let shift = 6 - 2 * (x & 3);
                    let lvl = (row[x >> 2] >> shift) & 0b11;
                    luma.push(lvl * 85);
                }
            }
        }
        other => panic!("unexpected PNG format: {other:?}"),
    }

    DecodedGray {
        width,
        height,
        color_type,
        bit_depth,
        luma,
    }
}

fn write_rgb_diff_png(path: &Path, expected: &DecodedGray, actual: &DecodedGray) {
    let w = expected.width.max(actual.width);
    let h = expected.height.max(actual.height);
    let mut rgb = vec![0u8; (w * h * 3) as usize];

    for y in 0..h {
        for x in 0..w {
            let e = if x < expected.width && y < expected.height {
                expected.luma[(y * expected.width + x) as usize]
            } else {
                128
            };
            let a = if x < actual.width && y < actual.height {
                actual.luma[(y * actual.width + x) as usize]
            } else {
                128
            };
            let off = ((y * w + x) * 3) as usize;
            if e == a {
                // Dim matching background slightly so red diff pixels pop.
                let v = (a as u16 * 3 / 4 + 64).min(255) as u8;
                rgb[off] = v;
                rgb[off + 1] = v;
                rgb[off + 2] = v;
            } else {
                // Highlight pixel mismatch in bright red.
                rgb[off] = 255;
                rgb[off + 1] = 24;
                rgb[off + 2] = 24;
            }
        }
    }

    let file = fs::File::create(path).expect("create diff PNG");
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("write diff header");
    writer.write_image_data(&rgb).expect("write diff data");
}

fn assert_golden_png(fixture_name: &str, rendered: &RenderedPng, expected_target: RenderTarget) {
    let expected_png_depth = match expected_target.bit_depth {
        BitDepth::One => png::BitDepth::One,
        BitDepth::Two => png::BitDepth::Two,
    };

    assert_eq!(rendered.width, expected_target.width);
    assert_eq!(rendered.height, expected_target.height);
    assert_eq!(rendered.bit_depth, expected_target.bit_depth);
    assert_eq!(rendered.sha256.len(), 64);

    let actual = decode_png_strict(&rendered.bytes);
    assert_eq!(actual.width, expected_target.width, "{fixture_name} width");
    assert_eq!(
        actual.height, expected_target.height,
        "{fixture_name} height"
    );
    assert_eq!(
        actual.color_type,
        png::ColorType::Grayscale,
        "{fixture_name} must be Grayscale"
    );
    assert_eq!(
        actual.bit_depth, expected_png_depth,
        "{fixture_name} bit depth"
    );

    let golden_path = golden_dir().join(format!("{fixture_name}.png"));
    if env::var("UPDATE_GOLDENS").as_deref() == Ok("1") {
        fs::create_dir_all(golden_dir()).expect("create golden dir");
        fs::write(&golden_path, &rendered.bytes).expect("write golden PNG");
        return;
    }

    assert!(
        golden_path.exists(),
        "missing golden PNG {}; run UPDATE_GOLDENS=1 cargo test -p vellum-render after visual inspection",
        golden_path.display()
    );

    let expected_bytes = fs::read(&golden_path).expect("read golden PNG");
    let expected = decode_png_strict(&expected_bytes);

    let mismatch = expected.width != actual.width
        || expected.height != actual.height
        || expected.bit_depth != actual.bit_depth
        || expected.luma != actual.luma;

    if mismatch {
        let out = diff_dir();
        fs::create_dir_all(&out).expect("create target/eink-diff");
        let exp_p = out.join(format!("{fixture_name}_expected.png"));
        let act_p = out.join(format!("{fixture_name}_actual.png"));
        let diff_p = out.join(format!("{fixture_name}_diff.png"));
        fs::write(&exp_p, &expected_bytes).expect("write expected PNG");
        fs::write(&act_p, &rendered.bytes).expect("write actual PNG");
        write_rgb_diff_png(&diff_p, &expected, &actual);

        let diff_pixels = expected
            .luma
            .iter()
            .zip(actual.luma.iter())
            .filter(|(a, b)| a != b)
            .count();
        panic!(
            "golden mismatch for '{fixture_name}': {diff_pixels} pixels differed.\n\
             Inspect artifacts:\n  expected: {}\n  actual:   {}\n  diff:     {}",
            exp_p.display(),
            act_p.display(),
            diff_p.display()
        );
    }
}

/// Generates a deterministic procedural gradient + geometric checkerboard RGB PNG in memory.
fn build_synthetic_test_image(width: u32, height: u32) -> Vec<u8> {
    let mut rgb = vec![0u8; (width * height * 3) as usize];
    for y in 0..height {
        for x in 0..width {
            let off = ((y * width + x) * 3) as usize;
            let gx = (x * 255 / width.max(1)) as u8;
            let gy = (y * 255 / height.max(1)) as u8;
            let in_checker = x >= width / 2 && y >= height / 2;
            let (r, g, b) = if in_checker {
                let cell = ((x / 20) + (y / 20)) % 2;
                let base: u8 = if cell == 0 { 220 } else { 40 };
                let wave = ((x as i32 - y as i32).abs() % 64) as u8;
                (
                    base.saturating_sub(wave / 2),
                    base,
                    base.saturating_add(wave / 2),
                )
            } else {
                // Smooth radial + linear gradient for Atkinson dithering verification.
                let dx = x as f32 - width as f32 * 0.28;
                let dy = y as f32 - height as f32 * 0.35;
                let dist = (dx * dx + dy * dy).sqrt();
                let ring = ((dist * 0.08).sin() * 48.0 + 128.0).clamp(0.0, 255.0) as u8;
                let v = ((gx as u16 + gy as u16 + ring as u16) / 3) as u8;
                (v, v, v)
            };
            rgb[off] = r;
            rgb[off + 1] = g;
            rgb[off + 2] = b;
        }
    }

    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().expect("synthetic PNG header");
        w.write_image_data(&rgb).expect("synthetic PNG data");
    }
    out
}

// --- Multi-Resolution Golden PNG Suite ---

#[test]
fn golden_homelab_command_800x480_1bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("homelab_command.json");
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_HOMELAB_COMMAND, &data, target)
        .expect("render homelab-command 800x480 1-bit");
    assert_golden_png("homelab_command_800x480_1bit", &png, target);
}

#[test]
fn golden_infra_containers_800x480_1bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("infra_containers.json");
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_INFRA_CONTAINERS, &data, target)
        .expect("render infra-containers 800x480 1-bit");
    assert_golden_png("infra_containers_800x480_1bit", &png, target);
}

#[test]
fn golden_weather_800x480_1bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("weather.json");
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_WEATHER, &data, target)
        .expect("render weather 800x480 1-bit");
    assert_golden_png("weather_800x480_1bit", &png, target);
}

#[test]
fn golden_alert_pin_800x480_1bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("alert_pin.json");
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_ALERT_PIN, &data, target)
        .expect("render alert-pin 800x480 1-bit");
    assert_golden_png("alert_pin_800x480_1bit", &png, target);
}

#[test]
fn golden_homelab_command_1872x1404_2bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("homelab_command.json");
    let target = RenderTarget::new(1872, 1404, BitDepth::Two, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_HOMELAB_COMMAND, &data, target)
        .expect("render homelab-command 1872x1404 2-bit");
    assert_golden_png("homelab_command_1872x1404_2bit", &png, target);
}

#[test]
fn golden_weather_480x800_1bit() {
    let renderer = Renderer::new();
    let data = load_fixture_json("weather.json");
    let target = RenderTarget::new(480, 800, BitDepth::One, DitherMode::Threshold).unwrap();
    let png = renderer
        .render_preset(PRESET_WEATHER, &data, target)
        .expect("render weather 480x800 1-bit portrait");
    assert_golden_png("weather_480x800_1bit", &png, target);
}

#[test]
fn golden_raster_atkinson_800x480_2bit() {
    let renderer = Renderer::new();
    let raw_img = build_synthetic_test_image(640, 384);
    let target = RenderTarget::new(800, 480, BitDepth::Two, DitherMode::Atkinson).unwrap();
    let png = renderer
        .render_image(&raw_img, target)
        .expect("render synthetic image Atkinson 2-bit");
    assert_golden_png("raster_atkinson_800x480_2bit", &png, target);
}

// --- Font Determinism Test ---

#[test]
fn fontdb_contains_only_bundled_faces_no_system_fonts() {
    let renderer = Renderer::new();
    let faces: Vec<_> = renderer.fontdb().faces().collect();
    assert_eq!(
        faces.len(),
        4,
        "fontdb MUST contain exactly the 4 bundled faces (never load_system_fonts)"
    );
    for face in &faces {
        let families: Vec<&str> = face.families.iter().map(|(f, _)| f.as_str()).collect();
        assert!(
            families
                .iter()
                .any(|f| *f == SANS_FAMILY || *f == MONO_FAMILY),
            "unexpected non-bundled font face loaded: {families:?}"
        );
    }
}

// --- Adversarial SVG Sanitizer Suite (`INV-SEC-02`) ---

#[test]
fn sanitizer_strips_script_and_foreign_object_subtrees() {
    let hostile = r##"<svg viewBox="0 0 100 100" xmlns="http://www.w3.org/2000/svg">
        <script>alert('xss')</script>
        <foreignObject width="100" height="100"><body xmlns="http://www.w3.org/1999/xhtml"><iframe src="https://evil.example"/></body></foreignObject>
        <iframe src="https://evil.example"/>
        <object data="https://evil.example/a.swf"/>
        <embed src="https://evil.example/b.swf"/>
        <audio src="https://evil.example/c.mp3"/>
        <video src="https://evil.example/d.mp4"/>
        <rect x="10" y="10" width="80" height="80" fill="#000000"/>
    </svg>"##;

    let clean = sanitize_svg(hostile).expect("sanitize hostile SVG");
    let lower = clean.to_ascii_lowercase();
    for forbidden in [
        "<script",
        "alert(",
        "foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<audio",
        "<video",
        "evil.example",
    ] {
        assert!(
            !lower.contains(forbidden),
            "sanitized SVG still contained '{forbidden}': {clean}"
        );
    }
    assert!(clean.contains("<rect"), "safe <rect> must be preserved");
}

#[test]
fn sanitizer_strips_event_handlers_and_external_or_js_uris() {
    let hostile = r##"<svg viewBox="0 0 200 100" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" onload="evil()">
        <defs><rect id="box" width="20" height="20" fill="#000"/></defs>
        <rect x="0" y="0" width="50" height="50" onclick="steal()" onmouseover="x()" fill="url(https://evil.example/paint.svg#p)"/>
        <use xlink:href="javascript:alert(1)" x="10" y="10"/>
        <use href="http://evil.example/sprite.svg#a" x="20" y="10"/>
        <use href="https://evil.example/sprite.svg#b" x="30" y="10"/>
        <use href="file:///etc/passwd" x="40" y="10"/>
        <use href="data:image/svg+xml;base64,PHN2Zz4=" x="50" y="10"/>
        <use xlink:href="#box" x="60" y="10"/>
        <text x="10" y="80" style="fill:url(http://evil.example/x);background:javascript:alert(1)">SAFE</text>
    </svg>"##;

    let clean = sanitize_svg(hostile).expect("sanitize event/uri SVG");
    let lower = clean
        .replace(r#"xmlns="http://www.w3.org/2000/svg""#, "")
        .to_ascii_lowercase();
    for forbidden in [
        "onload",
        "onclick",
        "onmouseover",
        "javascript:",
        "http://",
        "https://",
        "file://",
        "data:",
        "evil.example",
        "/etc/passwd",
    ] {
        assert!(
            !lower.contains(forbidden),
            "sanitized SVG leaked '{forbidden}': {clean}"
        );
    }
    assert!(
        clean.contains(r##"href="#box""##),
        "safe local fragment reference must be preserved: {clean}"
    );
}

#[test]
fn sanitizer_rejects_xml_dtd_and_entity_expansion() {
    let billion_laughs = r#"<?xml version="1.0"?>
    <!DOCTYPE svg [
      <!ENTITY lol "lol">
      <!ENTITY lol2 "&lol;&lol;&lol;&lol;">
    ]>
    <svg viewBox="0 0 100 100"><text x="10" y="50">&lol2;</text></svg>"#;

    let err = sanitize_svg(billion_laughs).expect_err("DTD/ENTITY must be rejected");
    assert!(
        err.to_string().contains("DTD") || err.to_string().contains("ENTITY"),
        "unexpected error: {err}"
    );

    let xxe = r#"<!DOCTYPE svg SYSTEM "http://169.254.169.254/latest/meta-data/"><svg/>"#;
    assert!(
        sanitize_svg(xxe).is_err(),
        "external DOCTYPE must be rejected"
    );
}

#[test]
fn sanitizer_strips_style_with_at_import_or_external_url() {
    let hostile_import = r##"<svg viewBox="0 0 100 100">
        <style>@import url("https://evil.example/leak.css"); .a { fill: #000; }</style>
        <rect class="a" x="5" y="5" width="90" height="90"/>
    </svg>"##;
    let clean = sanitize_svg(hostile_import).expect("sanitize @import style");
    assert!(!clean.to_ascii_lowercase().contains("@import"));
    assert!(!clean.to_ascii_lowercase().contains("evil.example"));

    let hostile_url = r##"<svg viewBox="0 0 100 100">
        <style>.a { fill: url(http://evil.example/x.svg#p); }</style>
        <rect class="a" x="5" y="5" width="90" height="90"/>
    </svg>"##;
    let clean2 = sanitize_svg(hostile_url).expect("sanitize external url style");
    assert!(!clean2.to_ascii_lowercase().contains("evil.example"));
    assert!(!clean2.to_ascii_lowercase().contains("<style"));

    // Safe local style is preserved.
    let safe_style = r##"<svg viewBox="0 0 100 100">
        <style>.ink { fill: #000000; }</style>
        <rect class="ink" x="5" y="5" width="90" height="90"/>
    </svg>"##;
    let clean3 = sanitize_svg(safe_style).expect("sanitize safe style");
    assert!(clean3.contains("<style>"));
}

#[test]
fn render_svg_scales_cleanly_to_arbitrary_dimensions() {
    let renderer = Renderer::new();
    let svg = r##"<svg viewBox="0 0 200 100" xmlns="http://www.w3.org/2000/svg">
        <rect x="4" y="4" width="192" height="92" fill="none" stroke="#000" stroke-width="4"/>
        <text x="100" y="60" font-family="sans-serif" font-size="28" font-weight="700" text-anchor="middle" fill="#000">VELLUM</text>
    </svg>"##;

    for (w, h, depth) in [(400, 200, BitDepth::One), (800, 480, BitDepth::Two)] {
        let target = RenderTarget::new(w, h, depth, DitherMode::Threshold).unwrap();
        let out = renderer.render_svg(svg, target).expect("render raw SVG");
        let dec = decode_png_strict(&out.bytes);
        assert_eq!((dec.width, dec.height), (w, h));
        assert!(dec.luma.contains(&0), "expected black pixels");
        assert!(dec.luma.contains(&255), "expected white pixels");
    }
}

// --- Dithering Algorithms, Image Limits, AlertPin & Fallback Coverage ---

#[test]
fn all_four_dithering_modes_produce_valid_1bit_and_2bit_pngs() {
    let renderer = Renderer::new();
    let raw = build_synthetic_test_image(200, 120);

    for depth in [BitDepth::One, BitDepth::Two] {
        for mode in [
            DitherMode::Atkinson,
            DitherMode::FloydSteinberg,
            DitherMode::Ordered,
            DitherMode::Threshold,
        ] {
            let target = RenderTarget::new(200, 120, depth, mode).unwrap();
            let png = renderer.render_image(&raw, target).expect("dither image");
            let dec = decode_png_strict(&png.bytes);
            assert_eq!((dec.width, dec.height), (200, 120));
            assert_eq!(dec.color_type, png::ColorType::Grayscale);
            let expected_bd = match depth {
                BitDepth::One => png::BitDepth::One,
                BitDepth::Two => png::BitDepth::Two,
            };
            assert_eq!(dec.bit_depth, expected_bd);
        }
    }
}

#[test]
fn render_image_enforces_max_image_bytes() {
    let renderer = Renderer::new();
    let oversized = vec![0u8; MAX_IMAGE_BYTES + 1];
    let target = RenderTarget::default();
    let err = renderer
        .render_image(&oversized, target)
        .expect_err("oversized image must fail");
    assert!(
        err.to_string().contains("too large"),
        "unexpected error: {err}"
    );
}

#[test]
fn sanitizer_blocks_css_quote_smuggling_and_comments() {
    // Classic quote-smuggled `/*` comment inside CSS string literal must not bypass URL checks.
    let smuggled = r##"<svg viewBox="0 0 100 100">
        <rect x="0" y="0" width="100" height="100" style="font-family:'/*';fill:url(https://evil.example/x);"/>
    </svg>"##;
    let clean = sanitize_svg(smuggled).expect("sanitize quote-smuggled style");
    assert!(!clean.to_ascii_lowercase().contains("evil.example"));
    assert!(!clean.contains("style="));

    let style_block_smuggle = r##"<svg viewBox="0 0 100 100">
        <style>.a { content: '/*'; fill: url(https://evil.example/y); }</style>
        <rect class="a" x="0" y="0" width="100" height="100"/>
    </svg>"##;
    let clean2 = sanitize_svg(style_block_smuggle).expect("sanitize style block");
    assert!(!clean2.to_ascii_lowercase().contains("evil.example"));
    assert!(!clean2.contains("<style"));
}

#[test]
fn sanitizer_blocks_deep_nesting_and_use_billion_laughs() {
    // Deep nesting (> 48) must return an error instead of risking stack overflow.
    let mut deep = String::from(r#"<svg viewBox="0 0 100 100">"#);
    for _ in 0..64 {
        deep.push_str("<g>");
    }
    deep.push_str(r#"<rect width="10" height="10"/>"#);
    for _ in 0..64 {
        deep.push_str("</g>");
    }
    deep.push_str("</svg>");
    assert!(
        sanitize_svg(&deep).is_err(),
        "deeply nested SVG must be rejected"
    );

    // Nested <use> inside <defs> (billion-laughs DAG) must be rejected.
    let use_bomb = r##"<svg viewBox="0 0 100 100">
        <defs>
            <g id="a"><rect width="10" height="10"/></g>
            <g id="b"><use href="#a"/><use href="#a"/><use href="#a"/></g>
        </defs>
        <use href="#b"/>
    </svg>"##;
    assert!(
        sanitize_svg(use_bomb).is_err(),
        "nested <use> inside <defs> must be rejected"
    );

    // Top-level <g id="..."> <use> DAG outside <defs>/<symbol> must also be rejected!
    let top_level_dag = r##"<svg viewBox="0 0 100 100">
        <g id="l0"><rect width="10" height="10"/></g>
        <g id="l1"><use href="#l0"/><use href="#l0"/></g>
        <g id="l2"><use href="#l1"/><use href="#l1"/></g>
    </svg>"##;
    assert!(
        sanitize_svg(top_level_dag).is_err(),
        "top-level <use> reference chain must be rejected"
    );
}

#[test]
fn sanitizer_drops_non_xlink_namespaced_attrs() {
    let svg = r##"<svg viewBox="0 0 100 100" xmlns:foo="http://example.com/foo">
        <rect x="0" y="0" width="100" height="100" fill="#000" foo:fill="#fff"/>
    </svg>"##;
    let clean = sanitize_svg(svg).expect("sanitize namespaced attr");
    // Must not emit duplicate `fill=` attributes (which would produce invalid XML).
    assert_eq!(clean.matches("fill=").count(), 1, "clean svg: {clean}");
    let renderer = Renderer::new();
    renderer
        .render_svg(&clean, RenderTarget::default())
        .expect("sanitized SVG must remain valid XML");
}

#[test]
fn render_blocks_decompression_bomb_and_oversized_canvas_area() {
    let renderer = Renderer::new();
    // 4096×4096 = 16.7M pixels exceeds MAX_CANVAS_PIXELS (4M) and must be rejected.
    assert!(
        RenderTarget::new(4096, 4096, BitDepth::One, DitherMode::Atkinson).is_err(),
        "4096x4096 render target must be rejected"
    );
    // 1872×1404 (2.63M pixels) remains allowed.
    assert!(RenderTarget::new(1872, 1404, BitDepth::Two, DitherMode::Atkinson).is_ok());

    // Build a tiny compressed PNG whose header claims 6000×6000 pixels (decompression bomb).
    let mut bomb = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bomb, 6000, 6000);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::One);
        let mut writer = enc.write_header().expect("write bomb header");
        let row_bytes = 6000usize.div_ceil(8);
        let zeros = vec![0u8; row_bytes * 6000];
        writer.write_image_data(&zeros).expect("write bomb data");
    }
    assert!(
        bomb.len() < MAX_IMAGE_BYTES,
        "compressed bomb should be well under MAX_IMAGE_BYTES (was {} bytes)",
        bomb.len()
    );
    let err = renderer
        .render_image(&bomb, RenderTarget::default())
        .expect_err("6000x6000 PNG decompression bomb must be rejected");
    assert!(
        !err.to_string().is_empty(),
        "expected decode limit error: {err}"
    );
}

#[test]
fn render_alert_pin_domain_struct_and_empty_fallback() {
    let renderer = Renderer::new();
    let target = RenderTarget::default();
    let alert = AlertPin {
        id: "alrt-1".to_owned(),
        device_id: Some("dev-1".to_owned()),
        key: "battery:dev-1".to_owned(),
        title: "LOW BATTERY WARNING".to_owned(),
        message: "Device voltage dropped to 3.24V. Connect USB-C charger soon.".to_owned(),
        severity: AlertSeverity::Warn,
        screen_id: None,
        expires_at: Some(chrono::Utc.with_ymd_and_hms(2026, 1, 16, 8, 0, 0).unwrap()),
        created_at: chrono::Utc.with_ymd_and_hms(2026, 1, 15, 8, 0, 0).unwrap(),
        cleared_at: None,
    };

    let alert_png = renderer
        .render_alert_pin(&alert, target)
        .expect("render AlertPin");
    let dec = decode_png_strict(&alert_png.bytes);
    assert_eq!((dec.width, dec.height), (800, 480));

    let fallback_png = renderer
        .render_empty_fallback(target)
        .expect("render empty fallback");
    let dec_fb = decode_png_strict(&fallback_png.bytes);
    assert_eq!((dec_fb.width, dec_fb.height), (800, 480));
}

#[test]
fn dsl_grid_and_all_eight_weather_glyphs_render_cleanly() {
    let renderer = Renderer::new();
    let all_glyphs = [
        (WeatherGlyph::Sun, "Sun"),
        (WeatherGlyph::Moon, "Moon"),
        (WeatherGlyph::Partly, "Partly"),
        (WeatherGlyph::Cloud, "Cloud"),
        (WeatherGlyph::Fog, "Fog"),
        (WeatherGlyph::Rain, "Rain"),
        (WeatherGlyph::Snow, "Snow"),
        (WeatherGlyph::Storm, "Storm"),
    ];

    let children = all_glyphs
        .iter()
        .map(|(g, name)| Block::WeatherHero {
            glyph: *g,
            temp: "72°".to_owned(),
            condition: (*name).to_owned(),
            feels_like: None,
            high: None,
            low: None,
            telemetry: vec![TelemetryCell {
                label: "GLYPH".to_owned(),
                value: (*name).to_owned(),
            }],
        })
        .collect();

    let doc = ScreenDoc {
        version: 1,
        title: "Weather Glyph Matrix".to_owned(),
        subtitle: None,
        dither: DitherMode::Threshold,
        bit_depth: BitDepth::One,
        header: Some(HeaderSpec {
            eyebrow: Some("DSL MATRIX".to_owned()),
            headline: "ALL 8 WEATHER GLYPHS".to_owned(),
            inverted: false,
            badges: vec![],
        }),
        body: Block::Grid {
            columns: 4,
            gap: Some(8.0),
            children,
        },
        footer: Some("GRID BLOCK VERIFICATION".to_owned()),
    };

    let target = RenderTarget::default();
    let png = renderer
        .render_dsl(&doc, target)
        .expect("render glyph grid");
    let dec = decode_png_strict(&png.bytes);
    assert_eq!((dec.width, dec.height), (800, 480));
}

// --- Security Hardening Round 3 Regression Tests ---

#[test]
fn render_image_extreme_aspect_ratio_crops_before_scaling_without_oom() {
    // Regression test for H1: a tiny 1x4096 PNG previously caused `resize_to_fill(800, 480)`
    // to allocate an 800x3,276,800 (~10 GB) intermediate buffer before cropping.
    let renderer = Renderer::new();
    let tall_strip = build_synthetic_test_image(1, 4096);
    let wide_strip = build_synthetic_test_image(4096, 1);
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();

    let png_tall = renderer
        .render_image(&tall_strip, target)
        .expect("1x4096 image must crop before resize without OOM");
    let png_wide = renderer
        .render_image(&wide_strip, target)
        .expect("4096x1 image must crop before resize without OOM");
    assert_eq!((png_tall.width, png_tall.height), (800, 480));
    assert_eq!((png_wide.width, png_wide.height), (800, 480));
}

#[test]
fn sanitizer_blocks_duplicate_id_use_shadowing_and_paint_complexity_bombs() {
    // Regression test for H2: stripped <script id="a"/> MUST NOT shadow <g id="a"><use .../></g>.
    let dup_id_shadow = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
        <script id="a">alert(1)</script>
        <g id="a"><use href="#b"/></g>
        <g id="b"><rect width="10" height="10"/></g>
        <use href="#a"/>
    </svg>"##;
    assert!(
        sanitize_svg(dup_id_shadow).is_err(),
        "duplicate element IDs across document must be rejected"
    );

    // Tiny <pattern> tile (1x1) rejected to prevent paint amplification.
    let tiny_pattern = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 480">
        <defs><pattern id="p" width="1" height="1" patternUnits="userSpaceOnUse"><rect width="1" height="1" fill="#000"/></pattern></defs>
        <rect width="800" height="480" fill="url(#p)"/>
    </svg>"##;
    assert!(
        sanitize_svg(tiny_pattern).is_err(),
        "1x1 pattern tile must be rejected"
    );

    // Oversized path `d` attribute rejected.
    let huge_d = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M0 0 {}"/></svg>"#,
        "L1 1 ".repeat(15_000)
    );
    assert!(
        sanitize_svg(&huge_d).is_err(),
        "oversized path d attribute must be rejected"
    );
}

#[test]
fn weather_preset_handles_multibyte_utf8_labels_without_panicking() {
    // Regression test for H3: multibyte UTF-8 timestamps must never panic on byte-index slices.
    let renderer = Renderer::new();
    let payload = serde_json::json!({
        "location": "Montréal",
        "current": { "temperature_2m": 12.0, "apparent_temperature": 10.0, "relative_humidity_2m": 60.0, "weather_code": 2, "wind_speed_10m": 10.0, "surface_pressure": 1015.0 },
        "hourly": {
            "time": ["2026-06-15Té0:00", "2026-06-15T€:00"],
            "temperature_2m": [12.0, 13.0],
            "precipitation_probability": [10.0, 20.0]
        },
        "daily": {
            "time": ["2026-éa-01", "1234-€-90"],
            "weather_code": [2, 3],
            "temperature_2m_max": [18.0, 19.0],
            "temperature_2m_min": [9.0, 10.0]
        }
    });
    let target = RenderTarget::default();
    let png = renderer
        .render_preset(PRESET_WEATHER, &payload, target)
        .expect("multibyte UTF-8 weather labels must render without panicking");
    assert_eq!((png.width, png.height), (800, 480));
}

#[test]
fn dsl_validate_rejects_oversized_collections_and_non_finite_values() {
    let many_items: Vec<_> = (0..100)
        .map(|i| vellum_core::dsl::StatusItem {
            label: format!("svc-{i}"),
            up: true,
            beats: vec![],
            ping_ms: None,
            uptime_pct: None,
        })
        .collect();
    let oversized = ScreenDoc {
        version: 1,
        title: "Too Big".to_owned(),
        subtitle: None,
        dither: DitherMode::Threshold,
        bit_depth: BitDepth::One,
        header: None,
        body: Block::StatusList {
            title: None,
            items: many_items,
        },
        footer: None,
    };
    assert!(oversized.validate().is_err());

    let nan_host = ScreenDoc {
        version: 1,
        title: "NaN Host".to_owned(),
        subtitle: None,
        dither: DitherMode::Threshold,
        bit_depth: BitDepth::One,
        header: None,
        body: Block::HostCard {
            title: "node-01".to_owned(),
            meta: None,
            metrics: vec![vellum_core::dsl::HostMetric {
                label: "CPU".to_owned(),
                pct: f32::NAN,
                value: "NaN".to_owned(),
            }],
        },
        footer: None,
    };
    assert!(nan_host.validate().is_err());
}

// --- Release-Mode Latency Benchmark (`just bench-render`) ---

#[test]
#[ignore]
fn bench_render_presets_under_25ms() {
    let renderer = Renderer::new();
    let target = RenderTarget::new(800, 480, BitDepth::One, DitherMode::Threshold).unwrap();
    let cases = [
        (
            PRESET_HOMELAB_COMMAND,
            load_fixture_json("homelab_command.json"),
        ),
        (
            PRESET_INFRA_CONTAINERS,
            load_fixture_json("infra_containers.json"),
        ),
        (PRESET_WEATHER, load_fixture_json("weather.json")),
        (PRESET_ALERT_PIN, load_fixture_json("alert_pin.json")),
    ];

    // Warm up font shaping / caches once.
    for (name, data) in &cases {
        renderer.render_preset(name, data, target).unwrap();
    }

    let iterations = 10u32;
    for (name, data) in &cases {
        let mut best_ms = f64::INFINITY;
        let mut total_ms = 0.0_f64;
        for _ in 0..iterations {
            let t0 = Instant::now();
            let out = renderer.render_preset(name, data, target).unwrap();
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            best_ms = best_ms.min(elapsed_ms);
            total_ms += elapsed_ms;
            assert!(!out.bytes.is_empty());
        }
        let avg_ms = total_ms / iterations as f64;
        println!(
            "bench preset={name:<18} avg={avg_ms:.2} ms  best={best_ms:.2} ms (budget < 25 ms)"
        );
        assert!(
            avg_ms < 25.0,
            "preset '{name}' exceeded 25 ms release budget: avg={avg_ms:.2} ms"
        );
    }
}
