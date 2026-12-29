//! Pure coordinate/filtering helpers and GPUI painters for `ChartPayload`
//! overlays handed off from the Home Strategies & Reports view.
//!
//! Terminology note: IB state bands use `"Bullish IB"` / `"Bearish IB"`
//! (roles `"bullish_ib"` / `"bearish_ib"`), never color-based names.

use std::collections::HashMap;

use bajang_core::quant_contract::{ChartBand, ChartMarker, ChartPayload, ChartSegment, ChartSeries};
use gpui::*;

use crate::overlays::{paint_dashed_hline, with_alpha};
use crate::theme::{ACCENT, ACCENT_DARK, CARD, DOWN_FG, NEUTRAL_FG, TEXT, UP_FG, WARN_FG};

/// Base half-size (in pixels) of rendered entry/exit markers.
pub const MARKER_RADIUS: f32 = 4.5;
/// Maximum distance (in pixels) from a marker center to any triangle/diamond vertex.
pub const MARKER_EXTENT: f32 = MARKER_RADIUS + 1.0;

/// Pixel bounds of the price plot area used when projecting `ChartPayload`
/// primitives onto the chart canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuantOverlayBounds {
    pub plot_left: f32,
    pub plot_width: f32,
    pub plot_top: f32,
    pub plot_height: f32,
}

impl QuantOverlayBounds {
    pub fn is_valid(&self) -> bool {
        self.plot_width.is_finite()
            && self.plot_height.is_finite()
            && self.plot_width > 0.0
            && self.plot_height > 0.0
    }

    pub fn plot_right(&self) -> f32 {
        self.plot_left + self.plot_width
    }

    pub fn plot_bottom(&self) -> f32 {
        self.plot_top + self.plot_height
    }
}

/// Projected rectangular band ready for painting behind candlesticks.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawBand {
    pub x0: f32,
    pub x1: f32,
    pub y_top: f32,
    pub y_bottom: f32,
    pub label: String,
    pub role: String,
    pub fill: Rgba,
    pub border: Rgba,
    pub label_color: Rgba,
}

/// Projected horizontal line segment ready for painting.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawSegment {
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
    pub label: String,
    pub role: String,
    pub color: Rgba,
    pub dashed: bool,
}

/// Semantic side for projected entry/exit markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerSide {
    Long,
    Short,
    Exit,
    Neutral,
}

/// Projected point marker ready for painting.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawMarker {
    pub x: f32,
    pub y: f32,
    pub side: MarkerSide,
    pub label: String,
    pub color: Rgba,
}

/// Projected continuous line series ready for painting.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawSeries {
    pub name: String,
    pub points: Vec<(f32, f32)>,
    pub color: Rgba,
}

/// Complete projected draw list for one frame of quant overlays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuantOverlayDrawList {
    pub bands: Vec<DrawBand>,
    pub segments: Vec<DrawSegment>,
    pub markers: Vec<DrawMarker>,
    pub series: Vec<DrawSeries>,
}

impl QuantOverlayDrawList {
    pub fn is_empty(&self) -> bool {
        self.bands.is_empty()
            && self.segments.is_empty()
            && self.markers.is_empty()
            && self.series.is_empty()
    }
}

/// Clips `[t0, t1]` against the visible timestamp window `[vis_start, vis_end]`.
/// Returns `None` if the interval does not intersect the visible window.
pub fn clip_time_range(t0: i64, t1: i64, vis_start: i64, vis_end: i64) -> Option<(i64, i64)> {
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    let (v_lo, v_hi) = if vis_start <= vis_end {
        (vis_start, vis_end)
    } else {
        (vis_end, vis_start)
    };
    if hi < v_lo || lo > v_hi {
        return None;
    }
    Some((lo.max(v_lo), hi.min(v_hi)))
}

/// Projects a UTC unix timestamp onto the horizontal plot coordinate axis using
/// the visible bar timestamps (sorted ascending). Out-of-range timestamps clamp
/// to the left/right edges of the plot.
pub fn timestamp_to_x(ts: i64, bar_timestamps: &[i64], plot_left: f32, plot_width: f32) -> f32 {
    let n = bar_timestamps.len();
    if n == 0 || !plot_width.is_finite() || plot_width <= 0.0 {
        return plot_left;
    }
    if n == 1 {
        return plot_left + plot_width * 0.5;
    }
    let slot_w = plot_width / n as f32;
    match bar_timestamps.binary_search(&ts) {
        Ok(idx) => plot_left + (idx as f32 + 0.5) * slot_w,
        Err(0) => plot_left,
        Err(idx) if idx >= n => plot_left + plot_width,
        Err(idx) => {
            let t_prev = bar_timestamps[idx - 1];
            let t_next = bar_timestamps[idx];
            let span = (t_next - t_prev) as f64;
            let frac = if span > 0.0 {
                ((ts - t_prev) as f64 / span).clamp(0.0, 1.0) as f32
            } else {
                0.5
            };
            plot_left + (idx as f32 - 0.5 + frac) * slot_w
        }
    }
}

/// Returns the `(fill, border, label_color)` theme colors for a `ChartBand` role.
fn band_style(role: &str) -> (Rgba, Rgba, Rgba) {
    let r = role.to_ascii_lowercase();
    let base = if r == "bullish_ib" || r.contains("bullish") {
        UP_FG
    } else if r == "bearish_ib" || r.contains("bearish") {
        DOWN_FG
    } else if r == "ib_formation" || r.contains("formation") {
        ACCENT
    } else if r == "no_trade" {
        NEUTRAL_FG
    } else {
        WARN_FG
    };
    let alpha = if r == "no_trade" { 0.10 } else { 0.13 };
    (with_alpha(base, alpha), with_alpha(base, 0.45), base)
}

/// Returns `(color, dashed)` using `theme.rs` colors for a `ChartSegment` role.
fn segment_style(role: &str, label: &str) -> (Rgba, bool) {
    let r = role.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    match r.as_str() {
        "ibh" => (UP_FG, false),
        "ibl" => (DOWN_FG, false),
        "ib_q25" | "ib_q50" | "ib_q75" => (NEUTRAL_FG, true),
        "upper" => (UP_FG, true),
        "lower" => (DOWN_FG, true),
        "base" | "base_price" | "poi" => (WARN_FG, false),
        "ib_ext_upper" | "ext_upper" => (ACCENT, true),
        "ib_ext_lower" | "ext_lower" => (ACCENT, true),
        _ if l == "base price" => (WARN_FG, false),
        _ if r.contains("ext") || l.contains("ext") => (ACCENT, true),
        _ if r.contains("q25") || r.contains("q50") || r.contains("q75") => (NEUTRAL_FG, true),
        _ => (ACCENT, false),
    }
}

/// Maps a raw wire side string to a semantic `MarkerSide` and `theme.rs` color.
fn marker_style(side: &str) -> (MarkerSide, Rgba) {
    match side.to_ascii_lowercase().as_str() {
        "long" | "buy" | "entry_long" => (MarkerSide::Long, UP_FG),
        "short" | "sell" | "entry_short" => (MarkerSide::Short, DOWN_FG),
        "exit" | "close" | "tp" | "sl" => (MarkerSide::Exit, WARN_FG),
        _ => (MarkerSide::Neutral, ACCENT),
    }
}

fn series_color(index: usize) -> Rgba {
    const PALETTE: [Rgba; 5] = [ACCENT, WARN_FG, UP_FG, DOWN_FG, NEUTRAL_FG];
    PALETTE[index % PALETTE.len()]
}

fn project_band(
    band: &ChartBand,
    vis_start: i64,
    vis_end: i64,
    bar_timestamps: &[i64],
    bounds: QuantOverlayBounds,
    price_to_y: &impl Fn(f64) -> f32,
) -> Option<DrawBand> {
    if !band.y_low.is_finite() || !band.y_high.is_finite() {
        return None;
    }
    let (ct0, ct1) = clip_time_range(band.t0.timestamp(), band.t1.timestamp(), vis_start, vis_end)?;
    let raw_x0 = timestamp_to_x(ct0, bar_timestamps, bounds.plot_left, bounds.plot_width);
    let raw_x1 = timestamp_to_x(ct1, bar_timestamps, bounds.plot_left, bounds.plot_width);
    let x0 = raw_x0.min(raw_x1).clamp(bounds.plot_left, bounds.plot_right());
    let mut x1 = raw_x0.max(raw_x1).clamp(bounds.plot_left, bounds.plot_right());
    if x1 - x0 < 2.0 {
        x1 = (x0 + 2.0).min(bounds.plot_right());
    }
    if x1 <= x0 {
        return None;
    }

    let y_a = price_to_y(band.y_low);
    let y_b = price_to_y(band.y_high);
    if !y_a.is_finite() || !y_b.is_finite() {
        return None;
    }
    let raw_top = y_a.min(y_b);
    let raw_bottom = y_a.max(y_b);
    if raw_bottom <= bounds.plot_top || raw_top >= bounds.plot_bottom() {
        return None;
    }
    let y_top = raw_top.max(bounds.plot_top);
    let y_bottom = raw_bottom.min(bounds.plot_bottom());
    if y_bottom <= y_top {
        return None;
    }
    let (fill, border, label_color) = band_style(&band.role);

    Some(DrawBand {
        x0,
        x1,
        y_top,
        y_bottom,
        label: band.label.clone(),
        role: band.role.clone(),
        fill,
        border,
        label_color,
    })
}

fn project_segment(
    seg: &ChartSegment,
    vis_start: i64,
    vis_end: i64,
    bar_timestamps: &[i64],
    bounds: QuantOverlayBounds,
    price_to_y: &impl Fn(f64) -> f32,
) -> Option<DrawSegment> {
    if !seg.price.is_finite() {
        return None;
    }
    let (ct0, ct1) = clip_time_range(seg.t0.timestamp(), seg.t1.timestamp(), vis_start, vis_end)?;
    let y = price_to_y(seg.price);
    if !y.is_finite() || y < bounds.plot_top || y > bounds.plot_bottom() {
        return None;
    }
    let raw_x0 = timestamp_to_x(ct0, bar_timestamps, bounds.plot_left, bounds.plot_width);
    let raw_x1 = timestamp_to_x(ct1, bar_timestamps, bounds.plot_left, bounds.plot_width);
    let x0 = raw_x0.min(raw_x1).clamp(bounds.plot_left, bounds.plot_right());
    let mut x1 = raw_x0.max(raw_x1).clamp(bounds.plot_left, bounds.plot_right());
    if x1 - x0 < 2.0 {
        x1 = (x0 + 2.0).min(bounds.plot_right());
    }
    let (color, dashed) = segment_style(&seg.role, &seg.label);

    Some(DrawSegment {
        x0,
        x1,
        y,
        label: seg.label.clone(),
        role: seg.role.clone(),
        color,
        dashed,
    })
}

fn project_marker(
    marker: &ChartMarker,
    vis_start: i64,
    vis_end: i64,
    bar_timestamps: &[i64],
    bounds: QuantOverlayBounds,
    price_to_y: &impl Fn(f64) -> f32,
) -> Option<DrawMarker> {
    if !marker.price.is_finite() {
        return None;
    }
    let ts = marker.ts_utc.timestamp();
    if ts < vis_start || ts > vis_end {
        return None;
    }
    let y = price_to_y(marker.price);
    if !y.is_finite() || y < bounds.plot_top || y > bounds.plot_bottom() {
        return None;
    }
    let min_x = bounds.plot_left + MARKER_EXTENT;
    let max_x = bounds.plot_right() - MARKER_EXTENT;
    let min_y = bounds.plot_top + MARKER_EXTENT;
    let max_y = bounds.plot_bottom() - MARKER_EXTENT;
    if min_x > max_x || min_y > max_y {
        return None;
    }
    let x = timestamp_to_x(ts, bar_timestamps, bounds.plot_left, bounds.plot_width)
        .clamp(min_x, max_x);
    let y = y.clamp(min_y, max_y);
    let (side, color) = marker_style(&marker.side);

    Some(DrawMarker {
        x,
        y,
        side,
        label: marker.label.clone(),
        color,
    })
}

fn project_series(
    series: &ChartSeries,
    index: usize,
    vis_start: i64,
    vis_end: i64,
    bar_timestamps: &[i64],
    bounds: QuantOverlayBounds,
    price_to_y: &impl Fn(f64) -> f32,
) -> Option<DrawSeries> {
    let mut points = Vec::new();
    for (ts_dt, price) in &series.points {
        if !price.is_finite() {
            continue;
        }
        let ts = ts_dt.timestamp();
        if ts < vis_start || ts > vis_end {
            continue;
        }
        let y = price_to_y(*price);
        if !y.is_finite() {
            continue;
        }
        let x = timestamp_to_x(ts, bar_timestamps, bounds.plot_left, bounds.plot_width)
            .clamp(bounds.plot_left, bounds.plot_right());
        let y_clamped = y.clamp(bounds.plot_top, bounds.plot_bottom());
        points.push((x, y_clamped));
    }
    if points.len() < 2 {
        return None;
    }
    Some(DrawSeries {
        name: series.name.clone(),
        points,
        color: series_color(index),
    })
}

/// Axis-aligned bounding box used for lightweight vertical label collision nudging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl LabelRect {
    pub fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        }
    }

    /// Returns `true` when two rectangles overlap with positive area.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
    }
}

/// Nudges a label box vertically (alternating up/down by `h + 2.0`) until it does
/// not overlap any previously placed label in `placed`, clamped inside
/// `[plot_top, plot_bottom - h]`. Returns `None` without recording a rect when
/// the plot height is smaller than `h`.
pub fn place_label_non_overlapping(
    placed: &mut Vec<LabelRect>,
    x: f32,
    desired_y: f32,
    w: f32,
    h: f32,
    plot_top: f32,
    plot_bottom: f32,
) -> Option<f32> {
    if !plot_top.is_finite()
        || !plot_bottom.is_finite()
        || !h.is_finite()
        || h <= 0.0
        || plot_bottom - plot_top < h
    {
        return None;
    }
    let max_y = plot_bottom - h;
    let base_y = desired_y.clamp(plot_top, max_y);
    let step = h + 2.0;

    let candidate = LabelRect::from_xywh(x, base_y, w, h);
    if !placed.iter().any(|r| r.overlaps(&candidate)) {
        placed.push(candidate);
        return Some(base_y);
    }

    // Alternate up/down around base_y within a bounded number of steps.
    for ring in 1..=16_i32 {
        let delta = ring as f32 * step;
        for signed_delta in [-delta, delta] {
            let y = (base_y + signed_delta).clamp(plot_top, max_y);
            let cand = LabelRect::from_xywh(x, y, w, h);
            if !placed.iter().any(|r| r.overlaps(&cand)) {
                placed.push(cand);
                return Some(y);
            }
        }
    }

    // Fallback when plot area is completely saturated: keep strictly clamped.
    placed.push(candidate);
    Some(base_y)
}

fn is_reversal_exit(marker: &DrawMarker) -> bool {
    marker.side == MarkerSide::Exit && marker.label.to_ascii_lowercase().contains("reversal")
}

fn is_flip_entry_side(side: MarkerSide) -> bool {
    matches!(side, MarkerSide::Long | MarkerSide::Short)
}

/// Returns the bar slot key for coalescing markers that land on the same bar or timestamp.
fn marker_bar_key(ts: i64, bar_timestamps: &[i64]) -> i64 {
    match bar_timestamps.binary_search(&ts) {
        Ok(idx) => idx as i64,
        Err(_) => ts,
    }
}

/// Coalesces same-bar `Exit (Reversal)` + `Entry (long)`/`Entry (short)` pairs
/// (at matching or nearby price) into a single `Flip S→L` or `Flip L→S` marker.
fn coalesce_reversal_markers(projected: Vec<(i64, DrawMarker)>) -> Vec<DrawMarker> {
    if projected.len() < 2 {
        return projected.into_iter().map(|(_, m)| m).collect();
    }

    let mut buckets: HashMap<i64, Vec<usize>> = HashMap::new();
    for (idx, (bar_key, _)) in projected.iter().enumerate() {
        buckets.entry(*bar_key).or_default().push(idx);
    }

    let max_y_gap = MARKER_EXTENT * 2.0;
    let mut consumed = vec![false; projected.len()];
    let mut flipped: HashMap<usize, (&'static str, MarkerSide, Rgba)> = HashMap::new();

    for indices in buckets.values() {
        if indices.len() < 2 {
            continue;
        }
        for &exit_idx in indices {
            if consumed[exit_idx] || !is_reversal_exit(&projected[exit_idx].1) {
                continue;
            }
            let exit_y = projected[exit_idx].1.y;
            let maybe_entry = indices.iter().copied().find(|&entry_idx| {
                !consumed[entry_idx]
                    && entry_idx != exit_idx
                    && is_flip_entry_side(projected[entry_idx].1.side)
                    && (projected[entry_idx].1.y - exit_y).abs() <= max_y_gap
            });
            if let Some(entry_idx) = maybe_entry {
                consumed[exit_idx] = true;
                let entry_side = projected[entry_idx].1.side;
                let (label, color) = match entry_side {
                    MarkerSide::Long => ("Flip S→L", UP_FG),
                    MarkerSide::Short => ("Flip L→S", DOWN_FG),
                    _ => unreachable!(),
                };
                flipped.insert(entry_idx, (label, entry_side, color));
            }
        }
    }

    let mut out = Vec::with_capacity(projected.len());
    for (idx, (_, mut marker)) in projected.into_iter().enumerate() {
        if consumed[idx] {
            continue;
        }
        if let Some((label, side, color)) = flipped.remove(&idx) {
            marker.label = label.to_string();
            marker.side = side;
            marker.color = color;
        }
        out.push(marker);
    }
    out
}

/// Projects an optional `ChartPayload` into a screen-space draw list.
/// Returns an empty draw list when `enabled` is `false`, `payload` is `None`,
/// there are no visible bars, or `bounds` are invalid.
pub fn build_draw_list(
    payload: Option<&ChartPayload>,
    enabled: bool,
    bar_timestamps: &[i64],
    bounds: QuantOverlayBounds,
    price_to_y: impl Fn(f64) -> f32,
) -> QuantOverlayDrawList {
    if !enabled || bar_timestamps.is_empty() || !bounds.is_valid() {
        return QuantOverlayDrawList::default();
    }
    let Some(payload) = payload else {
        return QuantOverlayDrawList::default();
    };
    let vis_start = *bar_timestamps.first().unwrap();
    let vis_end = *bar_timestamps.last().unwrap();
    let (vis_start, vis_end) = if vis_start <= vis_end {
        (vis_start, vis_end)
    } else {
        (vis_end, vis_start)
    };

    let bands = payload
        .bands
        .iter()
        .filter_map(|b| project_band(b, vis_start, vis_end, bar_timestamps, bounds, &price_to_y))
        .collect();
    let segments = payload
        .segments
        .iter()
        .filter_map(|s| {
            project_segment(s, vis_start, vis_end, bar_timestamps, bounds, &price_to_y)
        })
        .collect();
    let raw_markers: Vec<(i64, DrawMarker)> = payload
        .markers
        .iter()
        .filter_map(|m| {
            let draw = project_marker(m, vis_start, vis_end, bar_timestamps, bounds, &price_to_y)?;
            let key = marker_bar_key(m.ts_utc.timestamp(), bar_timestamps);
            Some((key, draw))
        })
        .collect();
    let markers = coalesce_reversal_markers(raw_markers);
    let series = payload
        .series
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            project_series(
                s,
                i,
                vis_start,
                vis_end,
                bar_timestamps,
                bounds,
                &price_to_y,
            )
        })
        .collect();

    QuantOverlayDrawList {
        bands,
        segments,
        markers,
        series,
    }
}

/// Collects finite prices from visible `ChartPayload` primitives so the price
/// scale keeps overlays in frame. Returns empty when disabled or absent so the
/// default chart scaling is completely untouched.
pub fn visible_payload_prices(
    payload: Option<&ChartPayload>,
    enabled: bool,
    bar_timestamps: &[i64],
) -> Vec<f64> {
    if !enabled || bar_timestamps.is_empty() {
        return Vec::new();
    }
    let Some(payload) = payload else {
        return Vec::new();
    };
    let vis_start = *bar_timestamps.first().unwrap();
    let vis_end = *bar_timestamps.last().unwrap();
    let (vis_start, vis_end) = if vis_start <= vis_end {
        (vis_start, vis_end)
    } else {
        (vis_end, vis_start)
    };

    let mut prices = Vec::new();
    for seg in &payload.segments {
        if seg.price.is_finite()
            && clip_time_range(seg.t0.timestamp(), seg.t1.timestamp(), vis_start, vis_end).is_some()
        {
            prices.push(seg.price);
        }
    }
    for band in &payload.bands {
        if clip_time_range(band.t0.timestamp(), band.t1.timestamp(), vis_start, vis_end).is_some() {
            if band.y_low.is_finite() {
                prices.push(band.y_low);
            }
            if band.y_high.is_finite() {
                prices.push(band.y_high);
            }
        }
    }
    for marker in &payload.markers {
        let ts = marker.ts_utc.timestamp();
        if marker.price.is_finite() && ts >= vis_start && ts <= vis_end {
            prices.push(marker.price);
        }
    }
    for s in &payload.series {
        for (ts_dt, price) in &s.points {
            let ts = ts_dt.timestamp();
            if price.is_finite() && ts >= vis_start && ts <= vis_end {
                prices.push(*price);
            }
        }
    }
    prices
}

/// Paints translucent bands behind candlesticks.
pub fn paint_quant_bands(
    window: &mut Window,
    cx: &mut App,
    draw_list: &QuantOverlayDrawList,
    plot_top: f32,
    plot_height: f32,
) {
    let plot_bottom = plot_top + plot_height;
    for band in &draw_list.bands {
        let y_top = band.y_top.max(plot_top);
        let y_bottom = band.y_bottom.min(plot_bottom);
        let w = band.x1 - band.x0;
        let h = y_bottom - y_top;
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        window.paint_quad(fill(
            Bounds::new(point(px(band.x0), px(y_top)), size(px(w), px(h))),
            band.fill,
        ));
        // Top & bottom subtle borders
        window.paint_quad(fill(
            Bounds::new(point(px(band.x0), px(y_top)), size(px(w), px(1.0))),
            band.border,
        ));
        window.paint_quad(fill(
            Bounds::new(
                point(px(band.x0), px((y_bottom - 1.0).max(y_top))),
                size(px(w), px(1.0)),
            ),
            band.border,
        ));
        // Left & right subtle borders
        window.paint_quad(fill(
            Bounds::new(point(px(band.x0), px(y_top)), size(px(1.0), px(h))),
            band.border,
        ));
        window.paint_quad(fill(
            Bounds::new(
                point(px((band.x1 - 1.0).max(band.x0)), px(y_top)),
                size(px(1.0), px(h)),
            ),
            band.border,
        ));

        if !band.label.is_empty() && w >= 36.0 && h >= 14.0 {
            let label = SharedString::from(band.label.clone());
            let run = TextRun {
                len: label.len(),
                font: font("sans-serif"),
                color: with_alpha(band.label_color, 0.92).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(label, px(9.5), &[run], None);
            let ty = (y_top + 2.0).clamp(plot_top, (plot_bottom - 12.0).max(plot_top));
            let _ = line.paint(
                point(px(band.x0 + 4.0), px(ty)),
                px(11.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// Paints continuous line series, horizontal segments, and entry/exit markers
/// above candlesticks.
pub fn paint_quant_foreground(
    window: &mut Window,
    cx: &mut App,
    draw_list: &QuantOverlayDrawList,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    plot_height: f32,
) {
    let plot_right = plot_left + plot_width;
    let plot_bottom = plot_top + plot_height;

    // 1. Optional continuous line series
    for series in &draw_list.series {
        if series.points.len() < 2 {
            continue;
        }
        let mut builder = PathBuilder::stroke(px(1.6));
        let mut iter = series.points.iter().copied();
        if let Some((x0, y0)) = iter.next() {
            builder.move_to(point(px(x0), px(y0)));
            for (x, y) in iter {
                builder.line_to(point(px(x), px(y)));
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, series.color);
            }
        }
    }

    // Track placed label bounding boxes across segments and markers in this paint pass.
    let mut placed_labels: Vec<LabelRect> =
        Vec::with_capacity(draw_list.segments.len() + draw_list.markers.len());

    // 2. Horizontal segments
    for seg in &draw_list.segments {
        let thickness = if seg.dashed { 1.25 } else { 1.6 };
        if seg.dashed {
            paint_dashed_hline(window, seg.x0, seg.x1, seg.y, thickness, 5.0, 4.0, seg.color);
        } else {
            let w = (seg.x1 - seg.x0).max(1.0);
            window.paint_quad(fill(
                Bounds::new(point(px(seg.x0), px(seg.y)), size(px(w), px(thickness))),
                seg.color,
            ));
        }

        if !seg.label.is_empty() && seg.x1 - seg.x0 >= 20.0 {
            let label_h = 12.0;
            let est_w = (seg.label.chars().count() as f32 * 5.8 + 4.0).clamp(16.0, 140.0);
            let lx = (seg.x0 + 3.0)
                .clamp(plot_left + 1.0, (plot_right - est_w - 1.0).max(plot_left + 1.0));
            let desired_ly = seg.y - label_h;
            if let Some(ly) = place_label_non_overlapping(
                &mut placed_labels,
                lx,
                desired_ly,
                est_w,
                label_h,
                plot_top,
                plot_bottom,
            ) {
                let label = SharedString::from(seg.label.clone());
                let run = TextRun {
                    len: label.len(),
                    font: font("sans-serif"),
                    color: seg.color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(label, px(9.5), &[run], None);
                let _ = line.paint(
                    point(px(lx), px(ly)),
                    px(11.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }

    // 3. Entry/exit markers
    let clamp_x = |vx: f32| vx.clamp(plot_left, plot_right);
    let clamp_y = |vy: f32| vy.clamp(plot_top, plot_bottom);
    for marker in &draw_list.markers {
        let r = MARKER_RADIUS;
        let mx = marker.x.clamp(plot_left + MARKER_EXTENT, (plot_right - MARKER_EXTENT).max(plot_left));
        let my = marker.y.clamp(plot_top + MARKER_EXTENT, (plot_bottom - MARKER_EXTENT).max(plot_top));
        if plot_width < MARKER_EXTENT * 2.0 || plot_height < MARKER_EXTENT * 2.0 {
            continue;
        }
        let mut path = PathBuilder::fill();
        match marker.side {
            MarkerSide::Long => {
                // Upward triangle
                path.move_to(point(px(clamp_x(mx)), px(clamp_y(my - r - 1.0))));
                path.line_to(point(px(clamp_x(mx - r)), px(clamp_y(my + r))));
                path.line_to(point(px(clamp_x(mx + r)), px(clamp_y(my + r))));
                path.close();
            }
            MarkerSide::Short => {
                // Downward triangle
                path.move_to(point(px(clamp_x(mx)), px(clamp_y(my + r + 1.0))));
                path.line_to(point(px(clamp_x(mx - r)), px(clamp_y(my - r))));
                path.line_to(point(px(clamp_x(mx + r)), px(clamp_y(my - r))));
                path.close();
            }
            MarkerSide::Exit | MarkerSide::Neutral => {
                // Diamond
                path.move_to(point(px(clamp_x(mx)), px(clamp_y(my - r))));
                path.line_to(point(px(clamp_x(mx + r)), px(clamp_y(my))));
                path.line_to(point(px(clamp_x(mx)), px(clamp_y(my + r))));
                path.line_to(point(px(clamp_x(mx - r)), px(clamp_y(my))));
                path.close();
            }
        }
        if let Ok(built) = path.build() {
            window.paint_path(built, marker.color);
        }

        // Crisp dark outline center dot for readability
        window.paint_quad(fill(
            Bounds::new(
                point(px(clamp_x(mx - 1.0)), px(clamp_y(my - 1.0))),
                size(px(2.0), px(2.0)),
            ),
            ACCENT_DARK,
        ));

        if !marker.label.is_empty() {
            let text_str = marker.label.clone();
            let pill_h = 13.0;
            let est_w = (text_str.chars().count() as f32 * 5.8 + 8.0).clamp(24.0, 120.0);
            let pill_x = (mx - est_w * 0.5).clamp(plot_left + 1.0, (plot_right - est_w - 1.0).max(plot_left + 1.0));
            let desired_pill_y = match marker.side {
                MarkerSide::Long => my + r + 3.0,
                MarkerSide::Short => my - r - 17.0,
                MarkerSide::Exit | MarkerSide::Neutral => my - r - 16.0,
            };
            if let Some(pill_y) = place_label_non_overlapping(
                &mut placed_labels,
                pill_x,
                desired_pill_y,
                est_w,
                pill_h,
                plot_top,
                plot_bottom,
            ) {
                window.paint_quad(fill(
                    Bounds::new(point(px(pill_x), px(pill_y)), size(px(est_w), px(pill_h))),
                    with_alpha(CARD, 0.90),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(pill_x), px(pill_y)), size(px(est_w), px(1.0))),
                    with_alpha(marker.color, 0.65),
                ));
                let label = SharedString::from(text_str);
                let run = TextRun {
                    len: label.len(),
                    font: font("sans-serif"),
                    color: TEXT.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(label, px(9.0), &[run], None);
                let _ = line.paint(
                    point(px(pill_x + 4.0), px(pill_y + 1.0)),
                    px(11.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_draw_list, clip_time_range, place_label_non_overlapping, segment_style,
        timestamp_to_x, visible_payload_prices, LabelRect, MarkerSide, QuantOverlayBounds,
        MARKER_EXTENT,
    };
    use crate::theme::{ACCENT, DOWN_FG, NEUTRAL_FG, UP_FG, WARN_FG};
    use bajang_core::quant_contract::ChartPayload;
    use serde_json::json;

    fn bounds() -> QuantOverlayBounds {
        QuantOverlayBounds {
            plot_left: 0.0,
            plot_width: 100.0,
            plot_top: 10.0,
            plot_height: 100.0,
        }
    }

    fn linear_price_to_y(p: f64) -> f32 {
        // Maps price 200 -> y=10 (top), price 100 -> y=110 (bottom)
        (210.0 - p) as f32
    }

    fn sample_payload() -> ChartPayload {
        serde_json::from_value(json!({
            "segments": [
                {
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:03:20Z",
                    "price": 160.0,
                    "label": "IBH",
                    "role": "ibh"
                },
                {
                    "t0": "1970-01-01T00:00:00Z",
                    "t1": "1970-01-01T00:00:50Z",
                    "price": 140.0,
                    "label": "Old",
                    "role": "ibl"
                },
                {
                    "t0": "1970-01-01T00:02:30Z",
                    "t1": "1970-01-01T00:05:00Z",
                    "price": 150.0,
                    "label": "Base Price",
                    "role": "base_price"
                },
                {
                    "t0": "1970-01-01T00:01:50Z",
                    "t1": "1970-01-01T00:03:10Z",
                    "price": 250.0,
                    "label": "Offscreen",
                    "role": "upper"
                }
            ],
            "bands": [
                {
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:02:20Z",
                    "y_low": 140.0,
                    "y_high": 160.0,
                    "label": "ib_formation",
                    "role": "ib_formation"
                },
                {
                    "t0": "1970-01-01T00:02:20Z",
                    "t1": "1970-01-01T00:03:40Z",
                    "y_low": 160.0,
                    "y_high": 180.0,
                    "label": "Bullish IB",
                    "role": "bullish_ib"
                },
                {
                    "t0": "1970-01-01T00:02:20Z",
                    "t1": "1970-01-01T00:03:40Z",
                    "y_low": 120.0,
                    "y_high": 140.0,
                    "label": "Bearish IB",
                    "role": "bearish_ib"
                },
                {
                    "t0": "1970-01-01T00:00:10Z",
                    "t1": "1970-01-01T00:00:20Z",
                    "y_low": 120.0,
                    "y_high": 130.0,
                    "label": "no_trade",
                    "role": "no_trade"
                }
            ],
            "markers": [
                {
                    "ts_utc": "1970-01-01T00:02:30Z",
                    "price": 161.0,
                    "side": "long",
                    "label": "Entry"
                },
                {
                    "ts_utc": "1970-01-01T00:03:00Z",
                    "price": 175.0,
                    "side": "exit",
                    "label": "TP"
                },
                {
                    "ts_utc": "1970-01-01T00:00:50Z",
                    "price": 150.0,
                    "side": "short",
                    "label": "OutsideLeft"
                },
                {
                    "ts_utc": "1970-01-01T00:04:10Z",
                    "price": 150.0,
                    "side": "short",
                    "label": "OutsideRight"
                }
            ],
            "series": [
                {
                    "name": "mid",
                    "points": [
                        ["1970-01-01T00:00:50Z", 145.0],
                        ["1970-01-01T00:01:40Z", 150.0],
                        ["1970-01-01T00:03:20Z", 165.0]
                    ]
                },
                {
                    "name": "too_short",
                    "points": [
                        ["1970-01-01T00:02:30Z", 150.0]
                    ]
                }
            ]
        }))
        .expect("deserialize sample payload")
    }

    #[test]
    fn toggle_off_returns_empty_draw_list_and_prices() {
        let payload = sample_payload();
        let ts = [100, 125, 150, 175, 200];

        let dl = build_draw_list(Some(&payload), false, &ts, bounds(), linear_price_to_y);
        assert!(dl.is_empty());

        let prices = visible_payload_prices(Some(&payload), false, &ts);
        assert!(prices.is_empty());
    }

    #[test]
    fn none_payload_or_empty_bars_return_empty_draw_list() {
        let ts = [100, 150, 200];
        assert!(build_draw_list(None, true, &ts, bounds(), linear_price_to_y).is_empty());

        let payload = sample_payload();
        assert!(build_draw_list(Some(&payload), true, &[], bounds(), linear_price_to_y).is_empty());

        let bad_bounds = QuantOverlayBounds {
            plot_width: 0.0,
            ..bounds()
        };
        assert!(build_draw_list(
            Some(&payload),
            true,
            &ts,
            bad_bounds,
            linear_price_to_y
        )
        .is_empty());
    }

    #[test]
    fn clip_time_range_handles_all_cases() {
        assert_eq!(clip_time_range(10, 50, 100, 200), None);
        assert_eq!(clip_time_range(210, 250, 100, 200), None);
        assert_eq!(clip_time_range(80, 120, 100, 200), Some((100, 120)));
        assert_eq!(clip_time_range(180, 240, 100, 200), Some((180, 200)));
        assert_eq!(clip_time_range(50, 250, 100, 200), Some((100, 200)));
        // Inverted endpoints are normalized
        assert_eq!(clip_time_range(190, 110, 100, 200), Some((110, 190)));
    }

    #[test]
    fn timestamp_to_x_maps_and_clamps_smoothly() {
        let ts = [100, 150, 200, 250];
        // slot_w = 25, centers at 12.5, 37.5, 62.5, 87.5
        assert!((timestamp_to_x(100, &ts, 0.0, 100.0) - 12.5).abs() < 1e-4);
        assert!((timestamp_to_x(250, &ts, 0.0, 100.0) - 87.5).abs() < 1e-4);
        assert!((timestamp_to_x(125, &ts, 0.0, 100.0) - 25.0).abs() < 1e-4);
        assert_eq!(timestamp_to_x(50, &ts, 0.0, 100.0), 0.0);
        assert_eq!(timestamp_to_x(300, &ts, 0.0, 100.0), 100.0);
    }

    #[test]
    fn build_draw_list_filters_and_clips_primitives() {
        let payload = sample_payload();
        let ts = [100, 125, 150, 175, 200];

        let dl = build_draw_list(Some(&payload), true, &ts, bounds(), linear_price_to_y);

        // Segments: IBH (in) and Base Price (clipped right) remain; Old (time) and Offscreen (price) dropped.
        assert_eq!(dl.segments.len(), 2);
        assert_eq!(dl.segments[0].label, "IBH");
        assert_eq!(dl.segments[0].color, UP_FG);
        assert!(!dl.segments[0].dashed);
        assert_eq!(dl.segments[1].label, "Base Price");
        assert_eq!(dl.segments[1].color, WARN_FG);
        assert!(dl.segments[1].x1 <= 100.0);

        // Bands: ib_formation, Bullish IB, Bearish IB remain; no_trade (outside time) dropped.
        assert_eq!(dl.bands.len(), 3);
        let labels: Vec<&str> = dl.bands.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, vec!["ib_formation", "Bullish IB", "Bearish IB"]);
        assert_eq!(dl.bands[1].label_color, UP_FG);
        assert_eq!(dl.bands[2].label_color, DOWN_FG);

        // Markers: Entry (long) and TP (exit) remain; OutsideLeft and OutsideRight dropped.
        assert_eq!(dl.markers.len(), 2);
        assert_eq!(dl.markers[0].side, MarkerSide::Long);
        assert_eq!(dl.markers[0].color, UP_FG);
        assert_eq!(dl.markers[1].side, MarkerSide::Exit);
        assert_eq!(dl.markers[1].color, WARN_FG);

        // Series: mid keeps 2 finite in-range points; too_short is dropped.
        assert_eq!(dl.series.len(), 1);
        assert_eq!(dl.series[0].name, "mid");
        assert_eq!(dl.series[0].points.len(), 2);
    }

    #[test]
    fn visible_payload_prices_collects_only_in_range_finite_values() {
        let payload = sample_payload();
        let ts = [100, 125, 150, 175, 200];

        let prices = visible_payload_prices(Some(&payload), true, &ts);
        // Should contain IBH (160), Base Price (150), Offscreen (250), visible bands, visible markers, visible series.
        assert!(prices.contains(&160.0));
        assert!(prices.contains(&150.0));
        assert!(prices.contains(&180.0));
        assert!(prices.contains(&120.0));
        assert!(prices.contains(&161.0));
        assert!(prices.contains(&175.0));
        assert!(prices.contains(&165.0));
        // Out-of-range segment/marker prices excluded:
        assert!(!prices.contains(&145.0));
        assert!(prices.iter().all(|p| p.is_finite()));
    }

    #[test]
    fn segment_styles_match_contract_roles() {
        let (q_color, q_dashed) = segment_style("ib_q50", "IB Q50");
        assert_eq!(q_color, NEUTRAL_FG);
        assert!(q_dashed);

        let (ext_color, ext_dashed) = segment_style("ib_ext_upper", "Ext +1x");
        assert_eq!(ext_color, ACCENT);
        assert!(ext_dashed);

        let (lower_color, lower_dashed) = segment_style("lower", "Lower");
        assert_eq!(lower_color, DOWN_FG);
        assert!(lower_dashed);
    }

    #[test]
    fn marker_bounds_are_clamped_within_plot_edges() {
        let payload: ChartPayload = serde_json::from_value(json!({
            "segments": [],
            "bands": [],
            "series": [],
            "markers": [
                {
                    "ts_utc": "1970-01-01T00:01:40Z", // left edge
                    "price": 200.0,                   // top edge (y=10)
                    "side": "long",
                    "label": "TopLeft"
                },
                {
                    "ts_utc": "1970-01-01T00:03:20Z", // right edge
                    "price": 100.0,                   // bottom edge (y=110)
                    "side": "short",
                    "label": "BottomRight"
                }
            ]
        }))
        .expect("deserialize edge marker payload");

        let b = bounds();
        let ts = [100, 150, 200];
        let dl = build_draw_list(Some(&payload), true, &ts, b, linear_price_to_y);
        assert_eq!(dl.markers.len(), 2);
        for m in &dl.markers {
            assert!(m.x - MARKER_EXTENT >= b.plot_left);
            assert!(m.x + MARKER_EXTENT <= b.plot_right());
            assert!(m.y - MARKER_EXTENT >= b.plot_top);
            assert!(m.y + MARKER_EXTENT <= b.plot_bottom());
        }

        // Plot smaller than 2 * MARKER_EXTENT skips markers so geometry cannot overflow.
        let tiny = QuantOverlayBounds {
            plot_left: 0.0,
            plot_width: 8.0,
            plot_top: 10.0,
            plot_height: 8.0,
        };
        let dl_tiny = build_draw_list(Some(&payload), true, &ts, tiny, linear_price_to_y);
        assert!(dl_tiny.markers.is_empty());
    }

    #[test]
    fn degenerate_and_out_of_bounds_bands_are_clipped_or_skipped() {
        let payload: ChartPayload = serde_json::from_value(json!({
            "segments": [],
            "markers": [],
            "series": [],
            "bands": [
                {
                    // Completely above plot top (y_low=220 -> y=-10, y_high=240 -> y=-30)
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:03:20Z",
                    "y_low": 220.0,
                    "y_high": 240.0,
                    "label": "Above",
                    "role": "ib_formation"
                },
                {
                    // Flush at plot bottom (y=110) — zero height inside plot
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:03:20Z",
                    "y_low": 100.0,
                    "y_high": 100.0,
                    "label": "FlushBottom",
                    "role": "bullish_ib"
                },
                {
                    // Partially below plot bottom (y_low=80 -> y=130, y_high=100.5 -> y=109.5)
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:03:20Z",
                    "y_low": 80.0,
                    "y_high": 100.5,
                    "label": "TinyBottom",
                    "role": "bearish_ib"
                },
                {
                    // Completely below plot bottom (y_low=50 -> y=160, y_high=80 -> y=130)
                    "t0": "1970-01-01T00:01:40Z",
                    "t1": "1970-01-01T00:03:20Z",
                    "y_low": 50.0,
                    "y_high": 80.0,
                    "label": "Below",
                    "role": "no_trade"
                }
            ]
        }))
        .expect("deserialize degenerate band payload");

        let b = bounds();
        let ts = [100, 150, 200];
        let dl = build_draw_list(Some(&payload), true, &ts, b, linear_price_to_y);
        assert_eq!(dl.bands.len(), 1);
        let tiny = &dl.bands[0];
        assert_eq!(tiny.label, "TinyBottom");
        assert!(tiny.y_top >= b.plot_top);
        assert!(tiny.y_bottom <= b.plot_bottom());
        assert!(tiny.y_bottom > tiny.y_top);
        assert!((tiny.y_bottom - tiny.y_top - 0.5).abs() < 1e-4);
    }

    #[test]
    fn coalesces_same_bar_reversal_pairs_and_keeps_standalone_markers() {
        let payload: ChartPayload = serde_json::from_value(json!({
            "segments": [],
            "bands": [],
            "series": [],
            "markers": [
                // Same-bar Exit (Reversal) + Entry (long) -> Flip S→L
                {
                    "ts_utc": "1970-01-01T00:01:40Z",
                    "price": 150.0,
                    "side": "exit",
                    "label": "Exit (Reversal)"
                },
                {
                    "ts_utc": "1970-01-01T00:01:40Z",
                    "price": 150.0,
                    "side": "long",
                    "label": "Entry (long)"
                },
                // Same-bar Entry (short) + Exit (Reversal) (reversed order) -> Flip L→S
                {
                    "ts_utc": "1970-01-01T00:02:30Z",
                    "price": 160.0,
                    "side": "short",
                    "label": "Entry (short)"
                },
                {
                    "ts_utc": "1970-01-01T00:02:30Z",
                    "price": 160.5,
                    "side": "exit",
                    "label": "Exit (Reversal)"
                },
                // Standalone Exit (Reversal) stays unchanged
                {
                    "ts_utc": "1970-01-01T00:02:55Z",
                    "price": 155.0,
                    "side": "exit",
                    "label": "Exit (Reversal)"
                },
                // Standalone Entry (long) stays unchanged
                {
                    "ts_utc": "1970-01-01T00:03:20Z",
                    "price": 145.0,
                    "side": "long",
                    "label": "Entry (long)"
                }
            ]
        }))
        .expect("deserialize reversal payload");

        let b = bounds();
        let ts = [100, 125, 150, 175, 200];
        let dl = build_draw_list(Some(&payload), true, &ts, b, linear_price_to_y);

        assert_eq!(dl.markers.len(), 4);

        assert_eq!(dl.markers[0].label, "Flip S→L");
        assert_eq!(dl.markers[0].side, MarkerSide::Long);
        assert_eq!(dl.markers[0].color, UP_FG);

        assert_eq!(dl.markers[1].label, "Flip L→S");
        assert_eq!(dl.markers[1].side, MarkerSide::Short);
        assert_eq!(dl.markers[1].color, DOWN_FG);

        assert_eq!(dl.markers[2].label, "Exit (Reversal)");
        assert_eq!(dl.markers[2].side, MarkerSide::Exit);

        assert_eq!(dl.markers[3].label, "Entry (long)");
        assert_eq!(dl.markers[3].side, MarkerSide::Long);

        for m in &dl.markers {
            assert!(m.x - MARKER_EXTENT >= b.plot_left);
            assert!(m.x + MARKER_EXTENT <= b.plot_right());
            assert!(m.y - MARKER_EXTENT >= b.plot_top);
            assert!(m.y + MARKER_EXTENT <= b.plot_bottom());
        }
    }

    #[test]
    fn label_collision_nudging_separates_and_clamps() {
        let mut placed: Vec<LabelRect> = Vec::new();
        let plot_top = 10.0;
        let plot_bottom = 60.0;
        let h = 12.0;

        // First label lands directly at desired_y.
        let y1 = place_label_non_overlapping(&mut placed, 20.0, 30.0, 40.0, h, plot_top, plot_bottom);
        assert_eq!(y1, Some(30.0));

        // Second overlapping label nudges upward by h + 2.0 = 14.0 -> 16.0.
        let y2 = place_label_non_overlapping(&mut placed, 25.0, 30.0, 40.0, h, plot_top, plot_bottom);
        assert_eq!(y2, Some(16.0));
        assert!(!placed[0].overlaps(&placed[1]));

        // Third overlapping label at the same spot cannot go further up past plot_top, so nudges down.
        let y3 = place_label_non_overlapping(&mut placed, 22.0, 30.0, 40.0, h, plot_top, plot_bottom);
        assert_eq!(y3, Some(44.0));
        assert!(!placed[0].overlaps(&placed[2]));
        assert!(!placed[1].overlaps(&placed[2]));

        // Near-top label clamps cleanly inside [plot_top, plot_bottom - h].
        let y4 = place_label_non_overlapping(&mut placed, 100.0, 2.0, 40.0, h, plot_top, plot_bottom);
        assert_eq!(y4, Some(plot_top));

        // Near-bottom label clamps cleanly inside [plot_top, plot_bottom - h].
        let y5 = place_label_non_overlapping(&mut placed, 100.0, 58.0, 40.0, h, plot_top, plot_bottom);
        assert_eq!(y5, Some(plot_bottom - h));

        for rect in &placed {
            assert!(rect.y0 >= plot_top);
            assert!(rect.y1 <= plot_bottom);
        }

        // Tiny plot shorter than label height skips placement without recording a rect.
        let mut tiny_placed: Vec<LabelRect> = Vec::new();
        assert_eq!(
            place_label_non_overlapping(&mut tiny_placed, 10.0, 10.0, 40.0, h, 10.0, 18.0),
            None
        );
        assert!(tiny_placed.is_empty());
    }
}
