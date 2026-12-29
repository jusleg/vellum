//! Proportional DSL -> SVG compiler for arbitrary e-ink canvas dimensions.
//!
//! Never hardcodes `800x480`: all typography, spacing, strokes, and vector
//! glyphs scale proportionally from the requested `(width, height)` target
//! and adapt cleanly to landscape, portrait, and high-DPI canvases.

use std::fmt::Write as _;

use vellum_core::dsl::{
    BadgeSpec, BarItem, Block, ForecastDay, HeaderSpec, HostMetric, ScreenDoc, StatusItem,
    TelemetryCell, WeatherGlyph,
};
use vellum_core::types::{BitDepth, RenderTarget};

use crate::fonts::{MONO_FAMILY, SANS_FAMILY};
use crate::sanitizer::{write_escaped_attr, write_escaped_text};

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - 2.0 * dx).max(0.0),
            h: (self.h - 2.0 * dy).max(0.0),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Palette {
    ink: &'static str,
    paper: &'static str,
    muted: &'static str,
    track_fill: &'static str,
    secondary_fill: &'static str,
    rule: &'static str,
}

impl Palette {
    fn for_depth(bit_depth: BitDepth) -> Self {
        match bit_depth {
            BitDepth::One => Self {
                ink: "#000000",
                paper: "#FFFFFF",
                muted: "#000000",
                track_fill: "#FFFFFF",
                secondary_fill: "url(#vellum-hatch)",
                rule: "#000000",
            },
            BitDepth::Two => Self {
                ink: "#000000",
                paper: "#FFFFFF",
                muted: "#555555",
                track_fill: "#CCCCCC",
                secondary_fill: "#AAAAAA",
                rule: "#555555",
            },
        }
    }
}

struct SvgCtx {
    buf: String,
    u: f32,
    palette: Palette,
    clip_seq: u32,
}

impl SvgCtx {
    fn new(width: u32, height: u32, bit_depth: BitDepth) -> Self {
        let u = (width.min(height) as f32 / 480.0).max(0.45);
        let mut buf = String::with_capacity(16 * 1024);
        let hatch_step = (5.0 * u).max(4.5);
        let hatch_stroke = (1.6 * u).max(1.4);
        let _ = write!(
            buf,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><defs><pattern id="vellum-hatch" width="{hatch_step:.2}" height="{hatch_step:.2}" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><line x1="0" y1="0" x2="0" y2="{hatch_step:.2}" stroke="#000000" stroke-width="{hatch_stroke:.2}"/></pattern></defs><rect x="0" y="0" width="{width}" height="{height}" fill="#FFFFFF"/>"##
        );
        Self {
            buf,
            u,
            palette: Palette::for_depth(bit_depth),
            clip_seq: 0,
        }
    }

    fn finish(mut self) -> String {
        self.buf.push_str("</svg>");
        self.buf
    }

    fn next_clip(&mut self, r: Rect) -> u32 {
        self.clip_seq += 1;
        let id = self.clip_seq;
        let _ = write!(
            self.buf,
            r#"<clipPath id="vc{id}"><rect x="{:.2}" y="{:.2}" width="{:.2}" height="{:.2}"/></clipPath>"#,
            r.x, r.y, r.w, r.h
        );
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rx: f32,
        fill: &str,
        stroke: Option<(&str, f32)>,
    ) {
        let _ = write!(
            self.buf,
            r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{rx:.2}" fill="{fill}""#
        );
        if let Some((col, sw)) = stroke {
            let _ = write!(self.buf, r#" stroke="{col}" stroke-width="{sw:.2}""#);
        }
        self.buf.push_str("/>");
    }

    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke: &str,
        sw: f32,
        dash: Option<&str>,
    ) {
        let _ = write!(
            self.buf,
            r#"<line x1="{x1:.2}" y1="{y1:.2}" x2="{x2:.2}" y2="{y2:.2}" stroke="{stroke}" stroke-width="{sw:.2}""#
        );
        if let Some(d) = dash {
            let _ = write!(self.buf, r#" stroke-dasharray="{d}""#);
        }
        self.buf.push_str("/>");
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        x: f32,
        baseline_y: f32,
        content: &str,
        size: f32,
        family: &str,
        bold: bool,
        fill: &str,
        anchor: &str,
        letter_spacing: Option<f32>,
    ) {
        let weight = if bold { "700" } else { "400" };
        let _ = write!(
            self.buf,
            r#"<text x="{x:.2}" y="{baseline_y:.2}" font-family="{family}" font-size="{size:.2}" font-weight="{weight}" fill="{fill}" text-anchor="{anchor}""#
        );
        if let Some(ls) = letter_spacing {
            let _ = write!(self.buf, r#" letter-spacing="{ls:.2}""#);
        }
        self.buf.push('>');
        write_escaped_text(content, &mut self.buf);
        self.buf.push_str("</text>");
    }
}

/// Compiles a validated `ScreenDoc` into a crisp monochrome SVG at `(target.width, target.height)`.
pub fn compile_dsl_to_svg(doc: &ScreenDoc, target: RenderTarget) -> String {
    let mut ctx = SvgCtx::new(target.width, target.height, target.bit_depth);
    let u = ctx.u;

    let pad_x = (16.0 * u).min(target.width as f32 * 0.04);
    let pad_y = (14.0 * u).min(target.height as f32 * 0.04);
    let mut avail = Rect {
        x: pad_x,
        y: pad_y,
        w: (target.width as f32 - 2.0 * pad_x).max(1.0),
        h: (target.height as f32 - 2.0 * pad_y).max(1.0),
    };

    if let Some(header) = &doc.header {
        let header_h = (56.0 * u).min(avail.h * 0.22).max(36.0 * u);
        let hrect = Rect {
            x: avail.x,
            y: avail.y,
            w: avail.w,
            h: header_h,
        };
        render_header(&mut ctx, header, hrect);
        let gap = 10.0 * u;
        avail.y += header_h + gap;
        avail.h = (avail.h - header_h - gap).max(1.0);
    }

    let footer_text = doc.footer.as_deref().filter(|s| !s.trim().is_empty());
    let footer_rect = if footer_text.is_some() {
        let fh = (19.0 * u).min(avail.h * 0.12);
        let fgap = 6.0 * u;
        let fr = Rect {
            x: avail.x,
            y: avail.y + avail.h - fh,
            w: avail.w,
            h: fh,
        };
        avail.h = (avail.h - fh - fgap).max(1.0);
        Some(fr)
    } else {
        None
    };

    render_block(&mut ctx, &doc.body, avail);

    if let (Some(text), Some(fr)) = (footer_text, footer_rect) {
        render_footer(&mut ctx, text, fr);
    }

    ctx.finish()
}

fn render_header(ctx: &mut SvgCtx, header: &HeaderSpec, r: Rect) {
    let u = ctx.u;
    let (fg, sub_fg, pad_in) = if header.inverted {
        ctx.rect(r.x, r.y, r.w, r.h, 5.0 * u, ctx.palette.ink, None);
        (ctx.palette.paper, ctx.palette.paper, 12.0 * u)
    } else {
        ctx.line(
            r.x,
            r.y + r.h,
            r.x + r.w,
            r.y + r.h,
            ctx.palette.ink,
            (2.0 * u).max(1.5),
            None,
        );
        (ctx.palette.ink, ctx.palette.muted, 0.0)
    };

    let inner = Rect {
        x: r.x + pad_in,
        y: r.y + (if header.inverted { 6.0 * u } else { 0.0 }),
        w: (r.w - 2.0 * pad_in).max(1.0),
        h: (r.h - (if header.inverted { 12.0 * u } else { 6.0 * u })).max(1.0),
    };

    // Layout badges right-to-left within at most 56% of header width.
    let badge_budget = inner.w * 0.56;
    let badge_gap = 6.0 * u;
    let badge_h = (inner.h * 0.88).min(40.0 * u).max(26.0 * u);
    let badge_y = inner.y + (inner.h - badge_h) * 0.5;
    let val_sz = (badge_h * 0.36).clamp(10.0 * u, 14.5 * u);
    let lbl_sz = (badge_h * 0.21).clamp(7.0 * u, 8.5 * u);

    let mut badge_layouts: Vec<(&BadgeSpec, f32)> = Vec::new();
    let mut used_badges_w = 0.0_f32;
    for badge in &header.badges {
        let vw = estimate_text_width(&badge.value, val_sz, true, true);
        let lw = estimate_text_width(&badge.label, lbl_sz, false, true);
        let bw = vw.max(lw) + 14.0 * u;
        let extra = if badge_layouts.is_empty() {
            bw
        } else {
            bw + badge_gap
        };
        if used_badges_w + extra <= badge_budget {
            used_badges_w += extra;
            badge_layouts.push((badge, bw));
        }
    }

    let mut cursor_right = inner.x + inner.w;
    for (badge, bw) in badge_layouts.iter().rev() {
        let bx = cursor_right - bw;
        let (bfill, bstroke, bfg) = match (header.inverted, badge.inverted) {
            (false, true) => (ctx.palette.ink, ctx.palette.ink, ctx.palette.paper),
            (false, false) => (ctx.palette.paper, ctx.palette.ink, ctx.palette.ink),
            (true, true) => (ctx.palette.paper, ctx.palette.paper, ctx.palette.ink),
            (true, false) => (ctx.palette.ink, ctx.palette.paper, ctx.palette.paper),
        };
        ctx.rect(
            bx,
            badge_y,
            *bw,
            badge_h,
            3.5 * u,
            bfill,
            Some((bstroke, (1.4 * u).max(1.0))),
        );
        let cx = bx + bw * 0.5;
        ctx.text(
            cx,
            badge_y + badge_h * 0.48,
            &badge.value,
            val_sz,
            MONO_FAMILY,
            true,
            bfg,
            "middle",
            None,
        );
        ctx.text(
            cx,
            badge_y + badge_h * 0.84,
            &badge.label,
            lbl_sz,
            SANS_FAMILY,
            true,
            bfg,
            "middle",
            Some(0.4 * u),
        );
        cursor_right = bx - badge_gap;
    }

    let left_w = if badge_layouts.is_empty() {
        inner.w
    } else {
        (cursor_right - inner.x - 4.0 * u).max(40.0 * u)
    };

    if let Some(eyebrow) = header.eyebrow.as_deref().filter(|s| !s.trim().is_empty()) {
        let eb_sz = (9.5 * u).min(inner.h * 0.24);
        let eb_txt = truncate_to_width(eyebrow, left_w, eb_sz, true, true);
        ctx.text(
            inner.x,
            inner.y + eb_sz * 1.05,
            &eb_txt,
            eb_sz,
            MONO_FAMILY,
            true,
            sub_fg,
            "start",
            Some(0.8 * u),
        );

        let mut hl_sz = (20.5 * u).min(inner.h * 0.48);
        let hl_est = estimate_text_width(&header.headline, hl_sz, false, true);
        if hl_est > left_w {
            hl_sz = (hl_sz * (left_w / hl_est)).max(13.5 * u);
        }
        let hl_txt = truncate_to_width(&header.headline, left_w, hl_sz, false, true);
        ctx.text(
            inner.x,
            inner.y + inner.h - 4.0 * u,
            &hl_txt,
            hl_sz,
            SANS_FAMILY,
            true,
            fg,
            "start",
            None,
        );
    } else {
        let mut hl_sz = (22.0 * u).min(inner.h * 0.58);
        let hl_est = estimate_text_width(&header.headline, hl_sz, false, true);
        if hl_est > left_w {
            hl_sz = (hl_sz * (left_w / hl_est)).max(14.0 * u);
        }
        let hl_txt = truncate_to_width(&header.headline, left_w, hl_sz, false, true);
        ctx.text(
            inner.x,
            inner.y + inner.h * 0.5 + hl_sz * 0.35,
            &hl_txt,
            hl_sz,
            SANS_FAMILY,
            true,
            fg,
            "start",
            None,
        );
    }
}

fn render_footer(ctx: &mut SvgCtx, text: &str, r: Rect) {
    let u = ctx.u;
    ctx.line(
        r.x,
        r.y,
        r.x + r.w,
        r.y,
        ctx.palette.rule,
        (1.0 * u).max(0.9),
        None,
    );
    let sz = (9.5 * u).min(r.h * 0.62);
    let clipped = truncate_to_width(text, r.w, sz, true, false);
    ctx.text(
        r.x,
        r.y + r.h * 0.55 + sz * 0.34,
        &clipped,
        sz,
        MONO_FAMILY,
        false,
        ctx.palette.muted,
        "start",
        None,
    );
}

fn render_block(ctx: &mut SvgCtx, block: &Block, r: Rect) {
    if r.w < 2.0 || r.h < 2.0 {
        return;
    }
    match block {
        Block::Columns {
            weights,
            divider,
            gap,
            children,
        } => render_columns(ctx, weights, *divider, *gap, children, r),
        Block::Rows {
            weights,
            divider,
            gap,
            children,
        } => render_rows(ctx, weights, *divider, *gap, children, r),
        Block::Grid {
            columns,
            gap,
            children,
        } => render_grid(ctx, *columns, *gap, children, r),
        Block::StatusList { title, items } => render_status_list(ctx, title.as_deref(), items, r),
        Block::HostCard {
            title,
            meta,
            metrics,
        } => render_host_card(ctx, title, meta.as_deref(), metrics, r),
        Block::BarChart { title, unit, items } => {
            render_bar_chart(ctx, title.as_deref(), unit.as_deref(), items, r);
        }
        Block::Sparkline {
            title,
            values,
            secondary_bars,
            labels,
            unit,
        } => render_sparkline(
            ctx,
            title.as_deref(),
            values,
            secondary_bars,
            labels,
            unit.as_deref(),
            r,
        ),
        Block::ForecastStrip { days } => render_forecast_strip(ctx, days, r),
        Block::MetricBanner {
            title,
            subtitle,
            value,
            unit,
        } => render_metric_banner(ctx, title, subtitle.as_deref(), value, unit.as_deref(), r),
        Block::BriefCard {
            title,
            subtitle,
            bullets,
            paragraphs,
            inverted,
        } => render_brief_card(
            ctx,
            title,
            subtitle.as_deref(),
            bullets,
            paragraphs,
            *inverted,
            r,
        ),
        Block::WeatherHero {
            glyph,
            temp,
            condition,
            feels_like,
            high,
            low,
            telemetry,
        } => render_weather_hero(
            ctx,
            *glyph,
            temp,
            condition,
            feels_like.as_deref(),
            high.as_deref(),
            low.as_deref(),
            telemetry,
            r,
        ),
    }
}

fn resolve_weights(weights: &[f32], n: usize) -> Vec<f32> {
    if weights.len() == n && weights.iter().all(|w| w.is_finite() && *w > 0.0) {
        let sum: f32 = weights.iter().sum();
        weights.iter().map(|w| w / sum).collect()
    } else {
        vec![1.0 / (n.max(1) as f32); n]
    }
}

fn render_columns(
    ctx: &mut SvgCtx,
    weights: &[f32],
    divider: bool,
    gap: Option<f32>,
    children: &[Block],
    r: Rect,
) {
    if children.is_empty() {
        return;
    }
    let u = ctx.u;
    let g = gap.unwrap_or(16.0) * u;
    let total_gap = g * (children.len().saturating_sub(1) as f32);
    let usable_w = (r.w - total_gap).max(1.0);
    let norm = resolve_weights(weights, children.len());

    let mut x = r.x;
    for (i, (child, w_frac)) in children.iter().zip(norm.iter()).enumerate() {
        let cw = usable_w * *w_frac;
        render_block(
            ctx,
            child,
            Rect {
                x,
                y: r.y,
                w: cw,
                h: r.h,
            },
        );
        if divider && i + 1 < children.len() {
            let dx = x + cw + g * 0.5;
            ctx.line(
                dx,
                r.y,
                dx,
                r.y + r.h,
                ctx.palette.rule,
                (1.2 * u).max(1.0),
                None,
            );
        }
        x += cw + g;
    }
}

fn render_rows(
    ctx: &mut SvgCtx,
    weights: &[f32],
    divider: bool,
    gap: Option<f32>,
    children: &[Block],
    r: Rect,
) {
    if children.is_empty() {
        return;
    }
    let u = ctx.u;
    let g = gap.unwrap_or(10.0) * u;
    let total_gap = g * (children.len().saturating_sub(1) as f32);
    let usable_h = (r.h - total_gap).max(1.0);
    let norm = resolve_weights(weights, children.len());

    let mut y = r.y;
    for (i, (child, h_frac)) in children.iter().zip(norm.iter()).enumerate() {
        let ch = usable_h * *h_frac;
        render_block(
            ctx,
            child,
            Rect {
                x: r.x,
                y,
                w: r.w,
                h: ch,
            },
        );
        if divider && i + 1 < children.len() {
            let dy = y + ch + g * 0.5;
            ctx.line(
                r.x,
                dy,
                r.x + r.w,
                dy,
                ctx.palette.rule,
                (1.2 * u).max(1.0),
                None,
            );
        }
        y += ch + g;
    }
}

fn render_grid(ctx: &mut SvgCtx, columns: usize, gap: Option<f32>, children: &[Block], r: Rect) {
    if children.is_empty() || columns == 0 {
        return;
    }
    let u = ctx.u;
    let g = gap.unwrap_or(10.0) * u;
    let cols = columns.max(1);
    let rows = children.len().div_ceil(cols);

    let cell_w = ((r.w - g * (cols.saturating_sub(1) as f32)) / cols as f32).max(1.0);
    let cell_h = ((r.h - g * (rows.saturating_sub(1) as f32)) / rows as f32).max(1.0);

    for (idx, child) in children.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let cr = Rect {
            x: r.x + col as f32 * (cell_w + g),
            y: r.y + row as f32 * (cell_h + g),
            w: cell_w,
            h: cell_h,
        };
        render_block(ctx, child, cr);
    }
}

fn render_section_header(ctx: &mut SvgCtx, title: &str, right_meta: Option<&str>, r: Rect) -> Rect {
    let u = ctx.u;
    let hh = (20.0 * u).min(r.h * 0.25);
    let sz = (10.5 * u).min(hh * 0.65);

    let right_w = if let Some(meta) = right_meta {
        let mw = estimate_text_width(meta, sz * 0.9, true, false) + 8.0 * u;
        ctx.text(
            r.x + r.w,
            r.y + sz * 1.0,
            meta,
            sz * 0.9,
            MONO_FAMILY,
            false,
            ctx.palette.muted,
            "end",
            None,
        );
        mw
    } else {
        0.0
    };

    let t = truncate_to_width(title, (r.w - right_w).max(20.0 * u), sz, false, true);
    ctx.text(
        r.x,
        r.y + sz * 1.0,
        &t,
        sz,
        SANS_FAMILY,
        true,
        ctx.palette.ink,
        "start",
        Some(0.6 * u),
    );
    ctx.line(
        r.x,
        r.y + hh - 3.0 * u,
        r.x + r.w,
        r.y + hh - 3.0 * u,
        ctx.palette.ink,
        (1.4 * u).max(1.0),
        None,
    );

    Rect {
        x: r.x,
        y: r.y + hh,
        w: r.w,
        h: (r.h - hh).max(0.0),
    }
}

fn render_status_list(ctx: &mut SvgCtx, title: Option<&str>, items: &[StatusItem], r: Rect) {
    let u = ctx.u;
    let body = if let Some(t) = title {
        render_section_header(ctx, t, None, r)
    } else {
        r
    };
    if items.is_empty() || body.h < 12.0 * u {
        return;
    }

    let n = items.len();
    let row_h = (body.h / n as f32).clamp(18.0 * u, 42.0 * u);
    let max_rows = (body.h / row_h).floor().max(1.0) as usize;
    let visible = &items[..n.min(max_rows)];

    let has_uptime = visible.iter().any(|i| i.uptime_pct.is_some());
    let has_ping = visible.iter().any(|i| i.ping_ms.is_some()) && body.w >= 230.0 * u;
    let has_beats = visible.iter().any(|i| !i.beats.is_empty()) && body.w >= 300.0 * u;

    let uptime_w = if has_uptime { 48.0 * u } else { 0.0 };
    let ping_w = if has_ping { 44.0 * u } else { 0.0 };
    let beats_w = if has_beats { 68.0 * u } else { 0.0 };

    let right_x = body.x + body.w;
    let uptime_x = right_x;
    let ping_x = right_x - uptime_w - (if has_uptime { 6.0 * u } else { 0.0 });
    let beats_end_x = ping_x - ping_w - (if has_ping { 8.0 * u } else { 0.0 });
    let beats_start_x = beats_end_x - beats_w;

    let label_right = if has_beats {
        beats_start_x - 8.0 * u
    } else if has_ping {
        ping_x - ping_w - 8.0 * u
    } else if has_uptime {
        uptime_x - uptime_w - 8.0 * u
    } else {
        right_x
    };

    let lbl_sz = (row_h * 0.44).clamp(10.0 * u, 13.5 * u);
    let meta_sz = (row_h * 0.36).clamp(8.5 * u, 11.0 * u);
    let dash_pat = format!("{:.1},{:.1}", 2.0 * u, 3.0 * u);

    for (idx, item) in visible.iter().enumerate() {
        let ry = body.y + idx as f32 * row_h;
        let cy = ry + row_h * 0.5;

        let label_x = if item.up {
            let rad = (4.2 * u).min(row_h * 0.22);
            let _ = write!(
                ctx.buf,
                r#"<circle cx="{:.2}" cy="{:.2}" r="{:.2}" fill="{}"/>"#,
                body.x + rad + 2.0 * u,
                cy,
                rad,
                ctx.palette.ink
            );
            body.x + rad * 2.0 + 10.0 * u
        } else {
            let pw = 36.0 * u;
            let ph = (15.0 * u).min(row_h * 0.72);
            ctx.rect(
                body.x,
                cy - ph * 0.5,
                pw,
                ph,
                3.0 * u,
                ctx.palette.ink,
                None,
            );
            let dsz = (8.5 * u).min(ph * 0.62);
            ctx.text(
                body.x + pw * 0.5,
                cy + dsz * 0.34,
                "DOWN",
                dsz,
                MONO_FAMILY,
                true,
                ctx.palette.paper,
                "middle",
                None,
            );
            body.x + pw + 7.0 * u
        };

        let max_label_w = (label_right - label_x).max(20.0 * u);
        let lbl = truncate_to_width(&item.label, max_label_w, lbl_sz, false, true);
        ctx.text(
            label_x,
            cy + lbl_sz * 0.34,
            &lbl,
            lbl_sz,
            SANS_FAMILY,
            true,
            ctx.palette.ink,
            "start",
            None,
        );

        if has_beats && !item.beats.is_empty() {
            let count = item.beats.len().min(12);
            let slice = &item.beats[item.beats.len() - count..];
            let bar_w = 3.6 * u;
            let bar_gap = 1.6 * u;
            let total_bw = count as f32 * bar_w + (count.saturating_sub(1) as f32) * bar_gap;
            let bx0 = beats_end_x - total_bw;
            let tall_h = (13.0 * u).min(row_h * 0.54);
            let short_h = (4.5 * u).max(2.5 * u);
            let bottom_y = cy + tall_h * 0.5;

            for (bi, &ok) in slice.iter().enumerate() {
                let bx = bx0 + bi as f32 * (bar_w + bar_gap);
                if ok {
                    ctx.rect(
                        bx,
                        bottom_y - tall_h,
                        bar_w,
                        tall_h,
                        0.6 * u,
                        ctx.palette.ink,
                        None,
                    );
                } else {
                    ctx.rect(
                        bx,
                        bottom_y - short_h,
                        bar_w,
                        short_h,
                        0.5 * u,
                        ctx.palette.paper,
                        Some((ctx.palette.ink, (1.1 * u).max(0.9))),
                    );
                }
            }
        }

        if has_ping {
            let ptxt = match item.ping_ms {
                Some(ms) => format!("{ms}ms"),
                None => "—".to_owned(),
            };
            ctx.text(
                ping_x,
                cy + meta_sz * 0.34,
                &ptxt,
                meta_sz,
                MONO_FAMILY,
                false,
                ctx.palette.muted,
                "end",
                None,
            );
        }

        if has_uptime {
            let utxt = match item.uptime_pct {
                Some(pct) if pct >= 99.95 => "100%".to_owned(),
                Some(pct) => format!("{pct:.1}%"),
                None => "—".to_owned(),
            };
            ctx.text(
                uptime_x,
                cy + meta_sz * 0.34,
                &utxt,
                meta_sz,
                MONO_FAMILY,
                true,
                ctx.palette.ink,
                "end",
                None,
            );
        }

        if idx + 1 < visible.len() {
            ctx.line(
                body.x,
                ry + row_h,
                right_x,
                ry + row_h,
                ctx.palette.rule,
                (1.1 * u).max(1.25),
                Some(&dash_pat),
            );
        }
    }
}

fn render_host_card(
    ctx: &mut SvgCtx,
    title: &str,
    meta: Option<&str>,
    metrics: &[HostMetric],
    r: Rect,
) {
    let u = ctx.u;
    ctx.rect(
        r.x,
        r.y,
        r.w,
        r.h,
        4.0 * u,
        ctx.palette.paper,
        Some((ctx.palette.ink, (1.5 * u).max(1.0))),
    );

    let inner = r.inset(9.0 * u, 7.0 * u);
    if inner.w < 24.0 * u || inner.h < 20.0 * u {
        return;
    }

    let head_h = (20.0 * u).min(inner.h * 0.30);
    let title_sz = (12.0 * u).min(head_h * 0.72);
    let meta_sz = (9.5 * u).min(head_h * 0.56);

    let mut meta_w = 0.0_f32;
    if let Some(m) = meta.filter(|s| !s.trim().is_empty()) {
        let est = estimate_text_width(m, meta_sz, true, false);
        if est < inner.w * 0.52 {
            ctx.text(
                inner.x + inner.w,
                inner.y + title_sz * 0.95,
                m,
                meta_sz,
                MONO_FAMILY,
                false,
                ctx.palette.muted,
                "end",
                None,
            );
            meta_w = est + 6.0 * u;
        }
    }

    let t = truncate_to_width(
        title,
        (inner.w - meta_w).max(24.0 * u),
        title_sz,
        false,
        true,
    );
    ctx.text(
        inner.x,
        inner.y + title_sz * 0.95,
        &t,
        title_sz,
        SANS_FAMILY,
        true,
        ctx.palette.ink,
        "start",
        None,
    );

    let sep_y = inner.y + head_h;
    ctx.line(
        inner.x,
        sep_y,
        inner.x + inner.w,
        sep_y,
        ctx.palette.rule,
        (1.0 * u).max(0.8),
        None,
    );

    if metrics.is_empty() {
        return;
    }

    let area_y = sep_y + 4.0 * u;
    let area_h = (inner.y + inner.h - area_y).max(1.0);
    let row_h = (area_h / metrics.len() as f32).clamp(12.0 * u, 28.0 * u);
    let lbl_sz = (row_h * 0.48).clamp(8.0 * u, 10.5 * u);

    let lbl_w = (32.0 * u).min(inner.w * 0.24);
    let val_w = (44.0 * u).min(inner.w * 0.30);
    let bar_x = inner.x + lbl_w + 4.0 * u;
    let bar_w = (inner.w - lbl_w - val_w - 10.0 * u).max(12.0 * u);
    let bar_h = (row_h * 0.46).clamp(6.0 * u, 11.0 * u);

    for (i, m) in metrics.iter().enumerate() {
        let ry = area_y + i as f32 * row_h;
        if ry + row_h > inner.y + inner.h + 1.0 {
            break;
        }
        let cy = ry + row_h * 0.5;
        let lbl = truncate_to_width(&m.label, lbl_w, lbl_sz, true, true);
        ctx.text(
            inner.x,
            cy + lbl_sz * 0.34,
            &lbl,
            lbl_sz,
            MONO_FAMILY,
            true,
            ctx.palette.ink,
            "start",
            None,
        );

        ctx.rect(
            bar_x,
            cy - bar_h * 0.5,
            bar_w,
            bar_h,
            1.5 * u,
            ctx.palette.track_fill,
            Some((ctx.palette.ink, (1.1 * u).max(0.9))),
        );
        let fill_frac = (m.pct / 100.0).clamp(0.0, 1.0);
        let fill_w = (bar_w * fill_frac).max(if fill_frac > 0.01 { 2.0 * u } else { 0.0 });
        if fill_w > 0.0 {
            ctx.rect(
                bar_x,
                cy - bar_h * 0.5,
                fill_w,
                bar_h,
                1.0 * u,
                ctx.palette.ink,
                None,
            );
        }

        let val = truncate_to_width(&m.value, val_w, lbl_sz, true, false);
        ctx.text(
            inner.x + inner.w,
            cy + lbl_sz * 0.34,
            &val,
            lbl_sz,
            MONO_FAMILY,
            false,
            ctx.palette.ink,
            "end",
            None,
        );
    }
}

fn render_bar_chart(
    ctx: &mut SvgCtx,
    title: Option<&str>,
    unit: Option<&str>,
    items: &[BarItem],
    r: Rect,
) {
    let u = ctx.u;
    let body = if let Some(t) = title {
        render_section_header(ctx, t, unit, r)
    } else {
        r
    };
    if items.is_empty() || body.h < 12.0 * u {
        return;
    }

    let n = items.len();
    let row_h = (body.h / n as f32).clamp(16.0 * u, 34.0 * u);
    let max_rows = (body.h / row_h).floor().max(1.0) as usize;
    let visible = &items[..n.min(max_rows)];

    let max_val = visible
        .iter()
        .map(|i| i.value.max(0.0))
        .fold(0.0_f32, f32::max)
        .max(1e-6);

    let lbl_col_w = (body.w * 0.36).clamp(105.0 * u, 250.0 * u);
    let val_col_w = (58.0 * u).min(body.w * 0.22);
    let bar_x = body.x + lbl_col_w + 8.0 * u;
    let bar_w = (body.w - lbl_col_w - val_col_w - 16.0 * u).max(24.0 * u);
    let bar_h = (row_h * 0.48).clamp(7.0 * u, 13.0 * u);
    let txt_sz = (row_h * 0.45).clamp(9.0 * u, 12.0 * u);
    let tag_sz = (txt_sz * 0.76).clamp(7.5 * u, 9.5 * u);

    for (idx, item) in visible.iter().enumerate() {
        let ry = body.y + idx as f32 * row_h;
        let cy = ry + row_h * 0.5;

        let mut tag_space = 0.0_f32;
        if let Some(tag) = item.tag.as_deref().filter(|s| !s.trim().is_empty()) {
            let tw = (estimate_text_width(tag, tag_sz, true, true) + 8.0 * u).min(lbl_col_w * 0.40);
            let th = (row_h * 0.58).clamp(11.0 * u, 15.0 * u);
            let tx = body.x + lbl_col_w - tw;
            ctx.rect(
                tx,
                cy - th * 0.5,
                tw,
                th,
                2.5 * u,
                ctx.palette.paper,
                Some((ctx.palette.ink, (1.0 * u).max(0.9))),
            );
            let tag_lbl = truncate_to_width(tag, tw - 4.0 * u, tag_sz, true, true);
            ctx.text(
                tx + tw * 0.5,
                cy + tag_sz * 0.34,
                &tag_lbl,
                tag_sz,
                MONO_FAMILY,
                true,
                ctx.palette.ink,
                "middle",
                None,
            );
            tag_space = tw + 6.0 * u;
        }

        let lbl = truncate_to_width(
            &item.label,
            (lbl_col_w - tag_space).max(20.0 * u),
            txt_sz,
            false,
            true,
        );
        ctx.text(
            body.x,
            cy + txt_sz * 0.34,
            &lbl,
            txt_sz,
            SANS_FAMILY,
            true,
            ctx.palette.ink,
            "start",
            None,
        );

        ctx.rect(
            bar_x,
            cy - bar_h * 0.5,
            bar_w,
            bar_h,
            1.8 * u,
            ctx.palette.track_fill,
            Some((ctx.palette.ink, (1.1 * u).max(0.9))),
        );
        let frac = (item.value.max(0.0) / max_val).clamp(0.0, 1.0);
        let fw = (bar_w * frac).max(if frac > 0.01 { 2.5 * u } else { 0.0 });
        if fw > 0.0 {
            ctx.rect(
                bar_x,
                cy - bar_h * 0.5,
                fw,
                bar_h,
                1.2 * u,
                ctx.palette.ink,
                None,
            );
        }

        let val_txt = truncate_to_width(&item.display_value, val_col_w, txt_sz * 0.92, true, true);
        ctx.text(
            body.x + body.w,
            cy + txt_sz * 0.32,
            &val_txt,
            txt_sz * 0.92,
            MONO_FAMILY,
            true,
            ctx.palette.ink,
            "end",
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_sparkline(
    ctx: &mut SvgCtx,
    title: Option<&str>,
    values: &[f32],
    secondary_bars: &[f32],
    labels: &[String],
    unit: Option<&str>,
    r: Rect,
) {
    let u = ctx.u;
    let (min_v, max_v) = if values.is_empty() {
        (0.0_f32, 1.0_f32)
    } else {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &v in values {
            if v.is_finite() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if !lo.is_finite() || !hi.is_finite() {
            (0.0, 1.0)
        } else if (hi - lo).abs() < 1e-4 {
            (lo - 1.0, hi + 1.0)
        } else {
            (lo, hi)
        }
    };

    let summary = if !values.is_empty() {
        let suffix = unit.unwrap_or("");
        Some(format!("{:.0}–{:.0}{suffix}", min_v, max_v))
    } else {
        unit.map(str::to_owned)
    };

    let body = if let Some(t) = title {
        render_section_header(ctx, t, summary.as_deref(), r)
    } else {
        r
    };
    if body.w < 40.0 * u || body.h < 32.0 * u {
        return;
    }

    let axis_sz = (8.8 * u).clamp(7.5 * u, 10.0 * u);
    let left_m = 32.0 * u;
    let right_m = 8.0 * u;
    let top_m = 8.0 * u;
    let bot_m = if labels.is_empty() { 8.0 * u } else { 18.0 * u };

    let plot = Rect {
        x: body.x + left_m,
        y: body.y + top_m,
        w: (body.w - left_m - right_m).max(10.0 * u),
        h: (body.h - top_m - bot_m).max(10.0 * u),
    };

    // Y-axis ticks & dashed mid gridline.
    let suffix = unit.unwrap_or("");
    let hi_lbl = format!("{:.0}{suffix}", max_v);
    let lo_lbl = format!("{:.0}{suffix}", min_v);
    ctx.text(
        plot.x - 5.0 * u,
        plot.y + axis_sz * 0.4,
        &hi_lbl,
        axis_sz,
        MONO_FAMILY,
        false,
        ctx.palette.muted,
        "end",
        None,
    );
    ctx.text(
        plot.x - 5.0 * u,
        plot.y + plot.h,
        &lo_lbl,
        axis_sz,
        MONO_FAMILY,
        false,
        ctx.palette.muted,
        "end",
        None,
    );

    let dash = format!("{:.1},{:.1}", 3.0 * u, 4.0 * u);
    ctx.line(
        plot.x,
        plot.y + plot.h * 0.5,
        plot.x + plot.w,
        plot.y + plot.h * 0.5,
        ctx.palette.rule,
        (1.1 * u).max(1.25),
        Some(&dash),
    );
    // Baseline.
    ctx.line(
        plot.x,
        plot.y + plot.h,
        plot.x + plot.w,
        plot.y + plot.h,
        ctx.palette.ink,
        (1.4 * u).max(1.3),
        None,
    );

    // Optional secondary bars (e.g. precipitation probability %).
    if !secondary_bars.is_empty() {
        let s_max = secondary_bars
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .fold(0.0_f32, f32::max);
        let denom = if s_max <= 100.0 {
            100.0
        } else {
            s_max.max(1.0)
        };
        let n = secondary_bars.len();
        let slot_w = plot.w / n as f32;
        let bw = (slot_w * 0.62).max(2.5 * u);
        for (i, &v) in secondary_bars.iter().enumerate() {
            if !v.is_finite() || v <= 0.0 {
                continue;
            }
            let bh = (plot.h * (v / denom).clamp(0.0, 1.0)).max(3.0 * u);
            let bx = plot.x + i as f32 * slot_w + (slot_w - bw) * 0.5;
            let by = plot.y + plot.h - bh;
            ctx.rect(
                bx,
                by,
                bw,
                bh,
                1.0 * u,
                ctx.palette.secondary_fill,
                Some((ctx.palette.ink, (1.25 * u).max(1.25))),
            );
        }
    }

    // Primary polyline.
    if !values.is_empty() {
        let span = (max_v - min_v).max(1e-4);
        let n = values.len();
        let mut pts = Vec::with_capacity(n);
        let mut poly = String::with_capacity(n * 16);

        for (i, &v) in values.iter().enumerate() {
            let x = if n == 1 {
                plot.x + plot.w * 0.5
            } else {
                plot.x + (i as f32 / (n - 1) as f32) * plot.w
            };
            let norm = ((v - min_v) / span).clamp(0.0, 1.0);
            let y = plot.y + plot.h - norm * plot.h;
            pts.push((x, y));
            if i > 0 {
                poly.push(' ');
            }
            let _ = write!(poly, "{x:.2},{y:.2}");
        }

        let _ = write!(
            ctx.buf,
            r#"<polyline points="{poly}" fill="none" stroke="{}" stroke-width="{:.2}" stroke-linecap="round" stroke-linejoin="round"/>"#,
            ctx.palette.ink,
            (2.2 * u).max(1.8)
        );

        let dot_r = (2.6 * u).max(2.0);
        if n <= 16 {
            for &(x, y) in &pts {
                let _ = write!(
                    ctx.buf,
                    r#"<circle cx="{x:.2}" cy="{y:.2}" r="{dot_r:.2}" fill="{}" stroke="{}" stroke-width="{:.2}"/>"#,
                    ctx.palette.ink,
                    ctx.palette.paper,
                    (1.0 * u).max(0.8)
                );
            }
        } else if let (Some(&(x0, y0)), Some(&(x1, y1))) = (pts.first(), pts.last()) {
            for (x, y) in [(x0, y0), (x1, y1)] {
                let _ = write!(
                    ctx.buf,
                    r#"<circle cx="{x:.2}" cy="{y:.2}" r="{dot_r:.2}" fill="{}"/>"#,
                    ctx.palette.ink
                );
            }
        }
    }

    // X-axis labels with collision-free stride.
    if !labels.is_empty() {
        let n = labels.len();
        let max_labels = ((plot.w / (36.0 * u)).floor() as usize).max(2);
        let step = n.div_ceil(max_labels).max(1);
        let ly = plot.y + plot.h + axis_sz * 1.35;
        for i in (0..n).step_by(step) {
            let x = if n == 1 {
                plot.x + plot.w * 0.5
            } else {
                plot.x + (i as f32 / (n - 1) as f32) * plot.w
            };
            let anchor = if i == 0 {
                "start"
            } else if i == n - 1 {
                "end"
            } else {
                "middle"
            };
            ctx.text(
                x,
                ly,
                &labels[i],
                axis_sz,
                MONO_FAMILY,
                false,
                ctx.palette.muted,
                anchor,
                None,
            );
        }
    }
}

fn render_forecast_strip(ctx: &mut SvgCtx, days: &[ForecastDay], r: Rect) {
    if days.is_empty() {
        return;
    }
    let u = ctx.u;
    let n = days.len();
    let col_w = r.w / n as f32;

    let mut gmin = f32::INFINITY;
    let mut gmax = f32::NEG_INFINITY;
    for d in days {
        gmin = gmin.min(d.low).min(d.high);
        gmax = gmax.max(d.high).max(d.low);
    }
    if !gmin.is_finite() || !gmax.is_finite() {
        gmin = 0.0;
        gmax = 100.0;
    }
    let gspan = (gmax - gmin).max(1.0);

    let day_sz = (11.5 * u).min(r.h * 0.12).min(col_w * 0.20);
    let temp_sz = (12.0 * u).min(r.h * 0.12).min(col_w * 0.22);
    let sub_sz = (9.5 * u).min(r.h * 0.095);
    let glyph_sz = (r.h * 0.28).min(col_w * 0.50).clamp(20.0 * u, 40.0 * u);

    for (i, d) in days.iter().enumerate() {
        let cx = r.x + (i as f32 + 0.5) * col_w;
        let col_x = r.x + i as f32 * col_w;

        if i > 0 {
            ctx.line(
                col_x,
                r.y + 4.0 * u,
                col_x,
                r.y + r.h - 4.0 * u,
                ctx.palette.rule,
                (1.0 * u).max(0.8),
                None,
            );
        }

        // Day label.
        let lbl = truncate_to_width(&d.label, col_w - 8.0 * u, day_sz, false, true);
        ctx.text(
            cx,
            r.y + day_sz * 1.15,
            &lbl,
            day_sz,
            SANS_FAMILY,
            true,
            ctx.palette.ink,
            "middle",
            Some(0.6 * u),
        );

        // Weather glyph.
        let gy = r.y + day_sz * 1.55 + (r.h * 0.04);
        render_weather_glyph(ctx, d.glyph, cx - glyph_sz * 0.5, gy, glyph_sz);

        // Precip % (if any).
        let precip_y = gy + glyph_sz + sub_sz * 1.2;
        if let Some(p) = d.precip_pct {
            let ptxt = if p > 0 {
                format!("{p}% rain")
            } else {
                "0% rain".to_owned()
            };
            let compact = if estimate_text_width(&ptxt, sub_sz, true, false) > col_w - 8.0 * u {
                format!("{p}%")
            } else {
                ptxt
            };
            ctx.text(
                cx,
                precip_y,
                &compact,
                sub_sz,
                MONO_FAMILY,
                false,
                ctx.palette.muted,
                "middle",
                None,
            );
        }

        // High / Low labels.
        let bar_h = (7.5 * u).min(r.h * 0.07).max(4.5 * u);
        let bar_y = r.y + r.h - bar_h - 6.0 * u;
        let temps_y = bar_y - 8.0 * u;

        let pair = format!("{} / {}", d.high_label, d.low_label);
        if estimate_text_width(&pair, temp_sz, true, true) <= col_w - 16.0 * u {
            ctx.text(
                cx,
                temps_y,
                &pair,
                temp_sz,
                MONO_FAMILY,
                true,
                ctx.palette.ink,
                "middle",
                None,
            );
        } else {
            ctx.text(
                cx,
                temps_y - temp_sz * 0.85,
                &d.high_label,
                temp_sz,
                MONO_FAMILY,
                true,
                ctx.palette.ink,
                "middle",
                None,
            );
            ctx.text(
                cx,
                temps_y + temp_sz * 0.20,
                &d.low_label,
                temp_sz * 0.90,
                MONO_FAMILY,
                false,
                ctx.palette.muted,
                "middle",
                None,
            );
        }

        // Proportional low-high temperature range bar.
        let bar_pad = (10.0 * u).min(col_w * 0.14);
        let bar_x = col_x + bar_pad;
        let bar_w = (col_w - 2.0 * bar_pad).max(12.0 * u);
        ctx.rect(
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            bar_h * 0.45,
            ctx.palette.track_fill,
            Some((ctx.palette.ink, (1.1 * u).max(0.9))),
        );

        let lo_f = ((d.low.min(d.high) - gmin) / gspan).clamp(0.0, 1.0);
        let hi_f = ((d.high.max(d.low) - gmin) / gspan).clamp(0.0, 1.0);
        let seg_x = bar_x + lo_f * bar_w;
        let seg_w = ((hi_f - lo_f) * bar_w)
            .max(4.5 * u)
            .min(bar_x + bar_w - seg_x);
        ctx.rect(
            seg_x,
            bar_y,
            seg_w,
            bar_h,
            bar_h * 0.45,
            ctx.palette.ink,
            None,
        );
    }
}

fn render_metric_banner(
    ctx: &mut SvgCtx,
    title: &str,
    subtitle: Option<&str>,
    value: &str,
    unit: Option<&str>,
    r: Rect,
) {
    let u = ctx.u;
    ctx.rect(r.x, r.y, r.w, r.h, 5.0 * u, ctx.palette.ink, None);
    let inner = r.inset(14.0 * u, 8.0 * u);
    if inner.w < 20.0 * u || inner.h < 16.0 * u {
        return;
    }

    let val_sz = (28.0 * u).min(inner.h * 0.72).max(14.0 * u);
    let unit_sz = (12.0 * u).min(val_sz * 0.55);

    let full_val = match unit.filter(|s| !s.trim().is_empty()) {
        Some(un) => format!("{value} {un}"),
        None => value.to_owned(),
    };
    let is_wave =
        matches!(value.trim(), ":wave:" | "👋") && unit.is_none_or(|s| s.trim().is_empty());
    let wave_side = (val_sz * 1.4).min(inner.h).min(inner.w * 0.45);
    let val_w = if is_wave {
        wave_side
    } else {
        estimate_text_width(&full_val, val_sz, true, true).min(inner.w * 0.52)
    };

    let cy = inner.y + inner.h * 0.5;
    if is_wave {
        // The bundled text faces have no emoji. Draw this standalone metric
        // in the foreground color so it works on a 1-bit inverted banner.
        let side = wave_side;
        let x = inner.x + inner.w - side;
        let y = cy - side / 2.0;
        let scale = side / 32.0;
        let ink = ctx.palette.paper;
        let _ = write!(
            ctx.buf,
            r#"<g transform="translate({x:.2} {y:.2}) scale({scale:.4})"><path fill="{ink}" transform="rotate(-24 16 16)" d="M9 18V8a1.5 1.5 0 0 1 3 0v7h1V5a1.5 1.5 0 0 1 3 0v10h1V4a1.5 1.5 0 0 1 3 0v11h1V8a1.5 1.5 0 0 1 3 0v12a8.5 8.5 0 0 1-16 4l-4-8q-1-3 2-2z"/><path fill="none" stroke="{ink}" stroke-width="1.6" stroke-linecap="round" d="M20 2q6 1 8 7M20 5q4 1 5 5M3 22q1 5 7 7M6 21q1 4 5 5"/></g>"#
        );
    } else if let Some(un) = unit.filter(|s| !s.trim().is_empty()) {
        let uw = estimate_text_width(un, unit_sz, true, false);
        ctx.text(
            inner.x + inner.w,
            cy + val_sz * 0.34,
            un,
            unit_sz,
            MONO_FAMILY,
            false,
            ctx.palette.paper,
            "end",
            None,
        );
        ctx.text(
            inner.x + inner.w - uw - 5.0 * u,
            cy + val_sz * 0.34,
            value,
            val_sz,
            MONO_FAMILY,
            true,
            ctx.palette.paper,
            "end",
            None,
        );
    } else {
        ctx.text(
            inner.x + inner.w,
            cy + val_sz * 0.34,
            value,
            val_sz,
            MONO_FAMILY,
            true,
            ctx.palette.paper,
            "end",
            None,
        );
    }

    let left_w = (inner.w - val_w - 10.0 * u).max(30.0 * u);
    let title_sz = (15.5 * u).min(inner.h * 0.44).max(11.0 * u);

    if let Some(sub) = subtitle.filter(|s| !s.trim().is_empty()) {
        let sub_sz = (10.5 * u).min(inner.h * 0.28).max(8.5 * u);
        let t = truncate_to_width(title, left_w, title_sz, false, true);
        let s = truncate_to_width(sub, left_w, sub_sz, true, false);
        ctx.text(
            inner.x,
            inner.y + inner.h * 0.40 + title_sz * 0.20,
            &t,
            title_sz,
            SANS_FAMILY,
            true,
            ctx.palette.paper,
            "start",
            Some(0.4 * u),
        );
        ctx.text(
            inner.x,
            inner.y + inner.h * 0.80 + sub_sz * 0.16,
            &s,
            sub_sz,
            MONO_FAMILY,
            false,
            ctx.palette.paper,
            "start",
            None,
        );
    } else {
        let t = truncate_to_width(title, left_w, title_sz, false, true);
        ctx.text(
            inner.x,
            cy + title_sz * 0.34,
            &t,
            title_sz,
            SANS_FAMILY,
            true,
            ctx.palette.paper,
            "start",
            Some(0.4 * u),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_brief_card(
    ctx: &mut SvgCtx,
    title: &str,
    subtitle: Option<&str>,
    bullets: &[String],
    paragraphs: &[String],
    inverted: bool,
    r: Rect,
) {
    let u = ctx.u;
    let (bg, fg, sub_fg) = if inverted {
        (ctx.palette.ink, ctx.palette.paper, ctx.palette.paper)
    } else {
        (ctx.palette.paper, ctx.palette.ink, ctx.palette.muted)
    };

    ctx.rect(
        r.x,
        r.y,
        r.w,
        r.h,
        4.5 * u,
        bg,
        Some((ctx.palette.ink, (1.6 * u).max(1.2))),
    );

    let inner = r.inset(12.0 * u, 10.0 * u);
    if inner.w < 30.0 * u || inner.h < 24.0 * u {
        return;
    }

    let clip_id = ctx.next_clip(inner);
    let _ = write!(ctx.buf, r#"<g clip-path="url(#vc{clip_id})">"#);

    let title_sz = (14.5 * u).min(inner.h * 0.16).max(11.0 * u);
    let t = truncate_to_width(title, inner.w, title_sz, false, true);
    let mut y = inner.y + title_sz * 0.95;
    ctx.text(
        inner.x,
        y,
        &t,
        title_sz,
        SANS_FAMILY,
        true,
        fg,
        "start",
        None,
    );

    if let Some(sub) = subtitle.filter(|s| !s.trim().is_empty()) {
        let sub_sz = (10.0 * u).max(8.5 * u);
        y += sub_sz * 1.35;
        let s = truncate_to_width(sub, inner.w, sub_sz, true, false);
        ctx.text(
            inner.x,
            y,
            &s,
            sub_sz,
            MONO_FAMILY,
            false,
            sub_fg,
            "start",
            None,
        );
    }

    y += 7.0 * u;
    ctx.line(
        inner.x,
        y,
        inner.x + inner.w,
        y,
        fg,
        (1.2 * u).max(1.0),
        None,
    );
    y += 10.0 * u;

    let body_sz = (11.8 * u).clamp(9.5 * u, 13.5 * u);
    let line_h = body_sz * 1.42;
    let max_y = inner.y + inner.h;

    for para in paragraphs {
        if y + body_sz > max_y {
            break;
        }
        let max_lines = (((max_y - y) / line_h).floor() as usize).max(1);
        let lines = wrap_lines(para, inner.w, body_sz, max_lines, false, false);
        for line in lines {
            if y + body_sz * 0.3 > max_y {
                break;
            }
            ctx.text(
                inner.x,
                y + body_sz * 0.78,
                &line,
                body_sz,
                SANS_FAMILY,
                false,
                fg,
                "start",
                None,
            );
            y += line_h;
        }
        y += 5.0 * u;
    }

    let bullet_indent = 12.0 * u;
    let sq = 4.2 * u;
    for b in bullets {
        if y + body_sz > max_y {
            break;
        }
        let max_lines = (((max_y - y) / line_h).floor() as usize).clamp(1, 3);
        let lines = wrap_lines(
            b,
            (inner.w - bullet_indent).max(20.0 * u),
            body_sz,
            max_lines,
            false,
            false,
        );
        for (li, line) in lines.iter().enumerate() {
            if y + body_sz * 0.3 > max_y {
                break;
            }
            if li == 0 {
                ctx.rect(
                    inner.x + 1.0 * u,
                    y + body_sz * 0.30,
                    sq,
                    sq,
                    0.6 * u,
                    fg,
                    None,
                );
            }
            ctx.text(
                inner.x + bullet_indent,
                y + body_sz * 0.78,
                line,
                body_sz,
                SANS_FAMILY,
                false,
                fg,
                "start",
                None,
            );
            y += line_h;
        }
        y += 3.5 * u;
    }

    ctx.buf.push_str("</g>");
}

#[allow(clippy::too_many_arguments)]
fn render_weather_hero(
    ctx: &mut SvgCtx,
    glyph: WeatherGlyph,
    temp: &str,
    condition: &str,
    feels_like: Option<&str>,
    high: Option<&str>,
    low: Option<&str>,
    telemetry: &[TelemetryCell],
    r: Rect,
) {
    let u = ctx.u;
    let has_tel = !telemetry.is_empty();
    let side_by_side = has_tel && r.w >= 340.0 * u && r.w > r.h * 1.35;

    let (hero_r, tel_r) = if !has_tel {
        (r, None)
    } else if side_by_side {
        let gap = 12.0 * u;
        let left_w = (r.w - gap) * 0.54;
        (
            Rect {
                x: r.x,
                y: r.y,
                w: left_w,
                h: r.h,
            },
            Some(Rect {
                x: r.x + left_w + gap,
                y: r.y,
                w: r.w - left_w - gap,
                h: r.h,
            }),
        )
    } else {
        let gap = 8.0 * u;
        let top_h = (r.h - gap) * 0.54;
        (
            Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: top_h,
            },
            Some(Rect {
                x: r.x,
                y: r.y + top_h + gap,
                w: r.w,
                h: r.h - top_h - gap,
            }),
        )
    };

    // Hero zone: glyph left, big temp + condition + feels/H/L right (vertically balanced).
    let glyph_sz = (hero_r.h * 0.52)
        .min(hero_r.w * 0.27)
        .clamp(34.0 * u, 68.0 * u);
    let tx = hero_r.x + glyph_sz + 12.0 * u;
    let tw = (hero_r.x + hero_r.w - tx).max(40.0 * u);

    let mut temp_sz = (44.0 * u).min(hero_r.h * 0.44).max(22.0 * u);
    let est_tw = estimate_text_width(temp, temp_sz, false, true);
    if est_tw > tw {
        temp_sz = (temp_sz * (tw / est_tw)).max(18.0 * u);
    }
    let cond_sz = (13.5 * u).min(hero_r.h * 0.16).max(10.0 * u);
    let meta_sz = (10.5 * u).min(hero_r.h * 0.13).max(8.5 * u);

    let mut hl_parts = Vec::new();
    if let Some(hi) = high {
        hl_parts.push(format!("H {hi}"));
    }
    if let Some(lo) = low {
        hl_parts.push(format!("L {lo}"));
    }
    let has_feels = feels_like.is_some();
    let has_hl = !hl_parts.is_empty();

    let extra_lines = usize::from(has_feels) + usize::from(has_hl);
    let block_h = temp_sz + cond_sz * 1.45 + (extra_lines as f32) * (meta_sz * 1.40);
    let top_y = hero_r.y + ((hero_r.h - block_h) * 0.5).max(0.0);

    let gy = top_y + ((block_h - glyph_sz) * 0.45).max(0.0);
    render_weather_glyph(ctx, glyph, hero_r.x + 2.0 * u, gy, glyph_sz);

    let temp_y = top_y + temp_sz * 0.88;
    ctx.text(
        tx,
        temp_y,
        temp,
        temp_sz,
        SANS_FAMILY,
        true,
        ctx.palette.ink,
        "start",
        None,
    );

    let cond_y = temp_y + cond_sz * 1.42;
    let cond = truncate_to_width(condition, tw, cond_sz, false, true);
    ctx.text(
        tx,
        cond_y,
        &cond,
        cond_sz,
        SANS_FAMILY,
        true,
        ctx.palette.ink,
        "start",
        None,
    );

    let mut cur_y = cond_y;
    if let Some(fl) = feels_like {
        cur_y += meta_sz * 1.42;
        let fl_str = truncate_to_width(&format!("Feels {fl}"), tw, meta_sz, true, false);
        ctx.text(
            tx,
            cur_y,
            &fl_str,
            meta_sz,
            MONO_FAMILY,
            false,
            ctx.palette.muted,
            "start",
            None,
        );
    }
    if has_hl {
        cur_y += meta_sz * 1.38;
        let hl_str = truncate_to_width(&hl_parts.join(" · "), tw, meta_sz, true, true);
        ctx.text(
            tx,
            cur_y,
            &hl_str,
            meta_sz,
            MONO_FAMILY,
            true,
            ctx.palette.ink,
            "start",
            None,
        );
    }

    // Telemetry 2x2 grid.
    if let Some(tr) = tel_r {
        let cells = &telemetry[..telemetry.len().min(4)];
        let cols = if cells.len() <= 1 { 1 } else { 2 };
        let rows = cells.len().div_ceil(cols);
        let cg = 6.0 * u;
        let cw = ((tr.w - cg * (cols - 1) as f32) / cols as f32).max(1.0);
        let ch = ((tr.h - cg * (rows.saturating_sub(1)) as f32) / rows as f32).max(1.0);
        let lbl_sz = (8.8 * u).min(ch * 0.22).max(7.5 * u);
        let val_sz = (14.0 * u).min(ch * 0.34).max(10.0 * u);

        for (i, cell) in cells.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cx = tr.x + col as f32 * (cw + cg);
            let cy = tr.y + row as f32 * (ch + cg);
            ctx.rect(
                cx,
                cy,
                cw,
                ch,
                3.5 * u,
                ctx.palette.paper,
                Some((ctx.palette.ink, (1.3 * u).max(1.25))),
            );
            let ltxt = truncate_to_width(&cell.label, cw - 12.0 * u, lbl_sz, true, true);
            let vtxt = truncate_to_width(&cell.value, cw - 12.0 * u, val_sz, true, true);
            ctx.text(
                cx + 8.0 * u,
                cy + ch * 0.38,
                &ltxt,
                lbl_sz,
                MONO_FAMILY,
                true,
                ctx.palette.muted,
                "start",
                Some(0.4 * u),
            );
            ctx.text(
                cx + 8.0 * u,
                cy + ch * 0.76,
                &vtxt,
                val_sz,
                MONO_FAMILY,
                true,
                ctx.palette.ink,
                "start",
                None,
            );
        }
    }
}

/// Renders one of the 8 built-in monochrome vector weather glyphs on a `48x48` coordinate grid.
fn render_weather_glyph(ctx: &mut SvgCtx, glyph: WeatherGlyph, x: f32, y: f32, size: f32) {
    let scale = size / 48.0;
    let _ = write!(
        ctx.buf,
        r#"<g transform="translate({x:.2},{y:.2}) scale({scale:.4})" fill="none" stroke="{}" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round">"#,
        ctx.palette.ink
    );
    match glyph {
        WeatherGlyph::Sun => {
            ctx.buf.push_str(
                r##"<circle cx="24" cy="24" r="9" fill="#FFFFFF"/><line x1="24" y1="5" x2="24" y2="10"/><line x1="24" y1="38" x2="24" y2="43"/><line x1="5" y1="24" x2="10" y2="24"/><line x1="38" y1="24" x2="43" y2="24"/><line x1="10.6" y1="10.6" x2="14.2" y2="14.2"/><line x1="33.8" y1="33.8" x2="37.4" y2="37.4"/><line x1="37.4" y1="10.6" x2="33.8" y2="14.2"/><line x1="14.2" y1="33.8" x2="10.6" y2="37.4"/>"##,
            );
        }
        WeatherGlyph::Moon => {
            ctx.buf.push_str(
                r##"<path d="M33 29.5A12.5 12.5 0 0 1 18.5 15a12.5 12.5 0 0 1 1.6-6.1A13.5 13.5 0 1 0 39.1 27.9 12.4 12.4 0 0 1 33 29.5Z" fill="#000000"/><line x1="36" y1="10" x2="36" y2="16"/><line x1="33" y1="13" x2="39" y2="13"/>"##,
            );
        }
        WeatherGlyph::Partly => {
            ctx.buf.push_str(
                r##"<circle cx="17" cy="18" r="6.5" fill="#FFFFFF"/><line x1="17" y1="6.5" x2="17" y2="9"/><line x1="6.5" y1="18" x2="9" y2="18"/><line x1="9.5" y1="10.5" x2="11.5" y2="12.5"/><line x1="24.5" y1="10.5" x2="22.5" y2="12.5"/><path d="M15 36h21a7 7 0 0 0 1-13.9A9.5 9.5 0 0 0 18.8 20a6.5 6.5 0 0 0-3.8 16Z" fill="#FFFFFF"/>"##,
            );
        }
        WeatherGlyph::Cloud => {
            ctx.buf.push_str(
                r##"<path d="M13 35h23a7.5 7.5 0 0 0 1.2-14.9A10.5 10.5 0 0 0 17 17.5a7.5 7.5 0 0 0-4 17.5Z" fill="#FFFFFF"/>"##,
            );
        }
        WeatherGlyph::Fog => {
            ctx.buf.push_str(
                r##"<path d="M13 28h23a6.5 6.5 0 0 0 1-12.9A9 9 0 0 0 19.5 13a6.5 6.5 0 0 0-6.5 15Z" fill="#FFFFFF"/><line x1="9" y1="34" x2="39" y2="34"/><line x1="13" y1="39.5" x2="35" y2="39.5"/>"##,
            );
        }
        WeatherGlyph::Rain => {
            ctx.buf.push_str(
                r##"<path d="M13 29h23a6.5 6.5 0 0 0 1-12.9A9.5 9.5 0 0 0 19 13.5 6.5 6.5 0 0 0 13 29Z" fill="#FFFFFF"/><line x1="16" y1="34" x2="13.5" y2="41"/><line x1="24.5" y1="34" x2="22" y2="41"/><line x1="33" y1="34" x2="30.5" y2="41"/>"##,
            );
        }
        WeatherGlyph::Snow => {
            ctx.buf.push_str(
                r##"<path d="M13 29h23a6.5 6.5 0 0 0 1-12.9A9.5 9.5 0 0 0 19 13.5 6.5 6.5 0 0 0 13 29Z" fill="#FFFFFF"/><circle cx="15" cy="36" r="1.8" fill="#000000"/><circle cx="24" cy="38.5" r="1.8" fill="#000000"/><circle cx="33" cy="36" r="1.8" fill="#000000"/><circle cx="19.5" cy="42" r="1.5" fill="#000000"/><circle cx="28.5" cy="42" r="1.5" fill="#000000"/>"##,
            );
        }
        WeatherGlyph::Storm => {
            ctx.buf.push_str(
                r##"<path d="M13 28h23a6.5 6.5 0 0 0 1-12.9A9.5 9.5 0 0 0 19 12.5 6.5 6.5 0 0 0 13 28Z" fill="#FFFFFF"/><polygon points="25,29 18,38 23.5,38 21.5,45 31,35 25.5,35" fill="#000000" stroke="none"/>"##,
            );
        }
    }
    ctx.buf.push_str("</g>");
}

fn char_width_ratio(ch: char, is_mono: bool, is_bold: bool) -> f32 {
    if is_mono {
        return 0.605;
    }
    let base = match ch {
        'i' | 'l' | 'I' | '|' | '!' | '.' | ',' | ':' | ';' | '\'' => 0.29,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '/' | ' ' => 0.36,
        'm' | 'w' | 'M' | 'W' => 0.84,
        'A'..='Z' => 0.66,
        '0'..='9' => 0.58,
        _ => 0.55,
    };
    if is_bold { base * 1.05 } else { base }
}

fn estimate_text_width(text: &str, font_size: f32, is_mono: bool, is_bold: bool) -> f32 {
    text.chars()
        .map(|c| char_width_ratio(c, is_mono, is_bold) * font_size)
        .sum()
}

fn truncate_to_width(
    text: &str,
    max_w: f32,
    font_size: f32,
    is_mono: bool,
    is_bold: bool,
) -> String {
    if estimate_text_width(text, font_size, is_mono, is_bold) <= max_w {
        return text.to_owned();
    }
    let ell_w = estimate_text_width("…", font_size, is_mono, is_bold);
    let budget = (max_w - ell_w).max(0.0);
    let mut out = String::new();
    let mut acc = 0.0_f32;
    for ch in text.chars() {
        let cw = char_width_ratio(ch, is_mono, is_bold) * font_size;
        if acc + cw > budget {
            break;
        }
        out.push(ch);
        acc += cw;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

fn wrap_lines(
    text: &str,
    max_w: f32,
    font_size: f32,
    max_lines: usize,
    is_mono: bool,
    is_bold: bool,
) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };

        if estimate_text_width(&candidate, font_size, is_mono, is_bold) <= max_w {
            current = candidate;
        } else if current.is_empty() {
            lines.push(truncate_to_width(word, max_w, font_size, is_mono, is_bold));
            if lines.len() >= max_lines {
                return lines;
            }
        } else {
            lines.push(current);
            if lines.len() >= max_lines {
                if let Some(last) = lines.last_mut() {
                    let extended = format!("{last} {word}");
                    *last = truncate_to_width(&extended, max_w, font_size, is_mono, is_bold);
                }
                return lines;
            }
            current = word.to_owned();
        }
    }

    if !current.is_empty() && lines.len() < max_lines {
        lines.push(truncate_to_width(
            &current, max_w, font_size, is_mono, is_bold,
        ));
    }
    lines
}

#[allow(dead_code)]
fn _keep_attr_escape_used(s: &str, out: &mut String) {
    write_escaped_attr(s, out);
}
