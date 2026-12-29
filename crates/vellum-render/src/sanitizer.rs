//! Strict allowlist SVG sanitizer (`INV-SEC-02`).
//!
//! Parses raw SVG using `roxmltree` (with DTD disabled) and re-serializes only
//! explicitly allowlisted elements and attributes:
//! - Rejects XML DTD / entity expansion (`<!DOCTYPE`, `<!ENTITY`, `<!ELEMENT`, `<!ATTLIST`).
//! - Strips disallowed elements and their entire subtrees (`script`, `foreignObject`,
//!   `iframe`, `object`, `embed`, `audio`, `video`, `image`, `a`, `animate*`, etc.).
//! - Strips `<style>` blocks containing `@import`, external URLs, or CSS escapes.
//! - Strips all `on*` event handler attributes.
//! - Strips `javascript:`, `vbscript:`, `data:`, `file:`, `http:`, `https:`, and
//!   any non-local `url(...)` references from `href`, `xlink:href`, `style`, and
//!   paint/clip/mask attributes.

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};

use crate::error::RenderError;

const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_SVG_NODES: usize = 25_000;
const MAX_SVG_DEPTH: usize = 48;
const MAX_SVG_USE_ELEMENTS: usize = 64;
const MAX_REUSABLE_PAINT_DEFS: usize = 32;
const MAX_PATH_DATA_BYTES: usize = 65_536;
const MIN_PATTERN_TILE_PX: f32 = 4.0;

const ALLOWED_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "title",
    "desc",
    "clipPath",
    "mask",
    "pattern",
    "linearGradient",
    "radialGradient",
    "stop",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "path",
    "text",
    "tspan",
    "textPath",
    "style",
];

const ALLOWED_ATTRS: &[&str] = &[
    "id",
    "class",
    "viewBox",
    "width",
    "height",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "d",
    "points",
    "transform",
    "preserveAspectRatio",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "opacity",
    "color",
    "display",
    "visibility",
    "overflow",
    "paint-order",
    "vector-effect",
    "shape-rendering",
    "text-rendering",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "font-variant",
    "font-stretch",
    "letter-spacing",
    "word-spacing",
    "text-anchor",
    "dominant-baseline",
    "alignment-baseline",
    "baseline-shift",
    "text-decoration",
    "dx",
    "dy",
    "rotate",
    "textLength",
    "lengthAdjust",
    "clip-path",
    "clip-rule",
    "clipPathUnits",
    "mask",
    "maskUnits",
    "maskContentUnits",
    "patternUnits",
    "patternContentUnits",
    "patternTransform",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "fx",
    "fy",
    "fr",
    "offset",
    "stop-color",
    "stop-opacity",
    "marker-start",
    "marker-mid",
    "marker-end",
    "style",
    "href",
];

/// Sanitizes an untrusted SVG document via strict allowlist re-serialization.
pub fn sanitize_svg(input: &str) -> Result<String, RenderError> {
    if input.len() > MAX_SVG_BYTES {
        return Err(RenderError::UnsafeSvg(format!(
            "SVG exceeds maximum size of {} bytes",
            MAX_SVG_BYTES
        )));
    }

    // Reject XML DTD / entity expansion up front (defense-in-depth alongside roxmltree).
    let upper = input.to_ascii_uppercase();
    for forbidden in ["<!DOCTYPE", "<!ENTITY", "<!ELEMENT", "<!ATTLIST"] {
        if upper.contains(forbidden) {
            return Err(RenderError::UnsafeSvg(format!(
                "XML DTD/entity declarations ({forbidden}) are forbidden"
            )));
        }
    }

    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_SVG_NODES as u32,
    };
    let doc = Document::parse_with_options(input, opts)
        .map_err(|e| RenderError::UnsafeSvg(format!("XML parse failed: {e}")))?;

    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(RenderError::UnsafeSvg(format!(
            "root element must be <svg>, found <{}>",
            root.tag_name().name()
        )));
    }

    // Pre-index all element IDs and REJECT duplicate IDs across the document so a
    // stripped/disallowed or earlier sibling element with the same `id` can never shadow
    // a surviving `<g id="..."><use .../></g>` during `<use>` DAG inspection.
    let mut id_map: HashMap<&str, Node<'_, '_>> = HashMap::new();
    for node in doc.descendants() {
        if node.is_element()
            && let Some(id) = node.attribute("id")
            && id_map.insert(id, node).is_some()
        {
            return Err(RenderError::UnsafeSvg(format!(
                "duplicate element id '{id}' is forbidden"
            )));
        }
    }

    let mut out = String::with_capacity(input.len().min(64 * 1024));
    let mut use_count = 0usize;
    let mut paint_def_count = 0usize;
    serialize_node(
        root,
        true,
        0,
        false,
        &id_map,
        &mut use_count,
        &mut paint_def_count,
        &mut out,
    )?;
    Ok(out)
}

fn subtree_contains_use(node: Node<'_, '_>, depth: usize) -> bool {
    if depth > MAX_SVG_DEPTH {
        return true;
    }
    if node.is_element() && node.tag_name().name() == "use" {
        return true;
    }
    node.children()
        .any(|child| subtree_contains_use(child, depth + 1))
}

#[allow(clippy::too_many_arguments)]
fn serialize_node(
    node: Node<'_, '_>,
    is_root: bool,
    depth: usize,
    in_reusable_def: bool,
    id_map: &HashMap<&str, Node<'_, '_>>,
    use_count: &mut usize,
    paint_def_count: &mut usize,
    out: &mut String,
) -> Result<(), RenderError> {
    if depth > MAX_SVG_DEPTH {
        return Err(RenderError::UnsafeSvg(format!(
            "SVG element nesting exceeds maximum depth of {MAX_SVG_DEPTH}"
        )));
    }

    if node.is_text() {
        if let Some(text) = node.text() {
            write_escaped_text(text, out);
        }
        return Ok(());
    }

    if !node.is_element() {
        return Ok(());
    }

    let tag = node.tag_name().name();
    if !ALLOWED_ELEMENTS.contains(&tag) {
        // Strip disallowed element and its entire subtree.
        return Ok(());
    }

    if matches!(
        tag,
        "pattern" | "mask" | "clipPath" | "linearGradient" | "radialGradient"
    ) {
        *paint_def_count += 1;
        if *paint_def_count > MAX_REUSABLE_PAINT_DEFS {
            return Err(RenderError::UnsafeSvg(format!(
                "SVG exceeds maximum of {MAX_REUSABLE_PAINT_DEFS} paint/clip/mask definitions"
            )));
        }
        if tag == "pattern" {
            for dim_attr in ["width", "height"] {
                if let Some(raw_dim) = node.attribute(dim_attr)
                    && let Some(px) = parse_plain_svg_length(raw_dim)
                    && px < MIN_PATTERN_TILE_PX
                {
                    return Err(RenderError::UnsafeSvg(format!(
                        "<pattern> {dim_attr} ({px}) is below minimum tile size of {MIN_PATTERN_TILE_PX}px"
                    )));
                }
            }
        }
    }

    if tag == "use" {
        if in_reusable_def {
            return Err(RenderError::UnsafeSvg(
                "nested <use> inside reusable container (<defs>/<symbol>/<pattern>/<mask>/<clipPath>) is forbidden"
                    .to_owned(),
            ));
        }
        for attr in node.attributes() {
            if attr.name() == "href"
                && let Some(target_id) = attr.value().trim().strip_prefix('#')
                && let Some(&target_node) = id_map.get(target_id)
                && subtree_contains_use(target_node, 0)
            {
                return Err(RenderError::UnsafeSvg(
                    "nested <use> reference chain is forbidden".to_owned(),
                ));
            }
        }
        *use_count += 1;
        if *use_count > MAX_SVG_USE_ELEMENTS {
            return Err(RenderError::UnsafeSvg(format!(
                "SVG exceeds maximum of {MAX_SVG_USE_ELEMENTS} <use> elements"
            )));
        }
    }

    if tag == "style" {
        let css: String = node
            .children()
            .filter_map(|c| c.text())
            .collect::<Vec<_>>()
            .join("");
        if is_safe_css(&css) {
            out.push_str("<style>");
            write_escaped_text(&css, out);
            out.push_str("</style>");
        }
        return Ok(());
    }

    out.push('<');
    out.push_str(tag);

    if is_root {
        out.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
    }

    let mut emitted_href = false;
    let mut emitted_attrs: Vec<&str> = Vec::new();
    for attr in node.attributes() {
        let name = attr.name();
        let lower_name = name.to_ascii_lowercase();

        // Block all DOM event handler attributes unconditionally.
        if lower_name.starts_with("on") {
            continue;
        }

        // Normalize xlink:href to SVG2 href if local fragment only; drop all other
        // namespaced attributes so duplicate/smuggled attributes cannot be emitted.
        if name == "href" {
            if !emitted_href && is_safe_local_fragment(attr.value()) {
                out.push_str(r#" href=""#);
                write_escaped_attr(attr.value().trim(), out);
                out.push('"');
                emitted_href = true;
            }
            continue;
        }
        if attr.namespace().is_some() {
            continue;
        }

        if !ALLOWED_ATTRS.contains(&name) || emitted_attrs.contains(&name) {
            continue;
        }

        let val = attr.value();
        if matches!(name, "d" | "points") && val.len() > MAX_PATH_DATA_BYTES {
            return Err(RenderError::UnsafeSvg(format!(
                "SVG '{name}' attribute exceeds maximum length of {MAX_PATH_DATA_BYTES} bytes"
            )));
        }
        if name == "style" {
            if !is_safe_css(val) {
                continue;
            }
        } else if !is_safe_attr_value(val) {
            continue;
        }

        emitted_attrs.push(name);
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        write_escaped_attr(val, out);
        out.push('"');
    }

    let mut has_children = false;
    for child in node.children() {
        if child.is_element() || (child.is_text() && !child.text().unwrap_or("").is_empty()) {
            has_children = true;
            break;
        }
    }

    if !has_children {
        out.push_str("/>");
        return Ok(());
    }

    let child_in_reusable_def =
        in_reusable_def || matches!(tag, "defs" | "symbol" | "pattern" | "mask" | "clipPath");
    out.push('>');
    for child in node.children() {
        serialize_node(
            child,
            false,
            depth + 1,
            child_in_reusable_def,
            id_map,
            use_count,
            paint_def_count,
            out,
        )?;
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
    Ok(())
}

fn parse_plain_svg_length(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.ends_with('%') {
        return None;
    }
    let numeric = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    numeric.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn is_safe_local_fragment(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix('#') else {
        return false;
    };
    !rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn contains_forbidden_scheme_or_token(raw: &str) -> bool {
    // Strip ASCII whitespace and control chars to thwart obfuscated schemes like "java\tscript:".
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect();

    const FORBIDDEN: &[&str] = &[
        "javascript:",
        "vbscript:",
        "data:",
        "file:",
        "http:",
        "https:",
        "ftp:",
        "blob:",
        "@import",
        "expression(",
        "-moz-binding",
        "behavior:",
    ];

    FORBIDDEN.iter().any(|tok| compact.contains(tok))
}

fn all_css_urls_are_local_fragments(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if &bytes[i..i + 4] == b"url(" {
            let start = i + 4;
            let Some(rel_end) = lower[start..].find(')') else {
                return false;
            };
            let inner = raw[start..start + rel_end]
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim();
            if !is_safe_local_fragment(inner) {
                return false;
            }
            i = start + rel_end + 1;
        } else {
            i += 1;
        }
    }
    true
}

fn is_safe_attr_value(val: &str) -> bool {
    if contains_forbidden_scheme_or_token(val) {
        return false;
    }
    all_css_urls_are_local_fragments(val)
}

fn is_safe_css(css: &str) -> bool {
    // Disallow CSS backslash escapes, CSS comments (`/*`/`*/` which can be smuggled
    // inside string literals to desync scanners), and `@`-rules (`@import`, `@font-face`).
    if css.contains('\\') || css.contains("/*") || css.contains("*/") || css.contains('@') {
        return false;
    }
    if contains_forbidden_scheme_or_token(css) {
        return false;
    }
    all_css_urls_are_local_fragments(css)
}

pub(crate) fn write_escaped_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

pub(crate) fn write_escaped_attr(val: &str, out: &mut String) {
    for ch in val.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}
