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

use roxmltree::{Document, Node, ParsingOptions};

use crate::error::RenderError;

const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_SVG_NODES: usize = 25_000;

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

    let mut out = String::with_capacity(input.len().min(64 * 1024));
    serialize_node(root, true, &mut out);
    Ok(out)
}

fn serialize_node(node: Node<'_, '_>, is_root: bool, out: &mut String) {
    if node.is_text() {
        if let Some(text) = node.text() {
            write_escaped_text(text, out);
        }
        return;
    }

    if !node.is_element() {
        return;
    }

    let tag = node.tag_name().name();
    if !ALLOWED_ELEMENTS.contains(&tag) {
        // Strip disallowed element and its entire subtree.
        return;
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
        return;
    }

    out.push('<');
    out.push_str(tag);

    if is_root {
        out.push_str(r#" xmlns="http://www.w3.org/2000/svg""#);
    }

    let mut emitted_href = false;
    for attr in node.attributes() {
        let name = attr.name();
        let lower_name = name.to_ascii_lowercase();

        // Block all DOM event handler attributes unconditionally.
        if lower_name.starts_with("on") {
            continue;
        }

        // Normalize xlink:href to SVG2 href if local fragment only.
        if name == "href" || (attr.namespace().is_some() && name == "href") {
            if !emitted_href && is_safe_local_fragment(attr.value()) {
                out.push_str(r#" href=""#);
                write_escaped_attr(attr.value().trim(), out);
                out.push('"');
                emitted_href = true;
            }
            continue;
        }

        if !ALLOWED_ATTRS.contains(&name) {
            continue;
        }

        let val = attr.value();
        if name == "style" {
            if !is_safe_css(val) {
                continue;
            }
        } else if !is_safe_attr_value(val) {
            continue;
        }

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
        return;
    }

    out.push('>');
    for child in node.children() {
        serialize_node(child, false, out);
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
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
    // Disallow CSS backslash escapes which could smuggle `@import` or `url(...)`.
    if css.contains('\\') {
        return false;
    }
    // Strip CSS /* ... */ comments before scanning.
    let stripped = strip_css_comments(css);
    if contains_forbidden_scheme_or_token(&stripped) {
        return false;
    }
    all_css_urls_are_local_fragments(&stripped)
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        if let Some(end) = rest.find("*/") {
            rest = &rest[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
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
