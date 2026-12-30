//! MACD-V oscillator sub-pane renderer (Alex Spiroglou 7-stage lifecycle).
//!
//! Renders aligned to the candlestick viewport `[visible_range]` using the
//! exact same `plot_left`, `plot_width`, and `slot_w` geometry.

use bajang_core::macdv::{HistState, MacdVSeries, MacdVStage};
use gpui::*;
use std::ops::Range;

use crate::theme::{c, BORDER, MUTED};

fn with_alpha(mut color: Rgba, alpha: f32) -> Rgba {
    color.a = alpha;
    color
}

const UP_COLOR: u32 = 0x60C0D8;
const DOWN_COLOR: u32 = 0xD84878;
const RANGE_COLOR: u32 = 0x8A8A8A;
const SIGNAL_COLOR: u32 = 0xC9CDD4;

fn stage_tint(stage: MacdVStage) -> Rgba {
    let alpha = match stage.depth() {
        0 => 0.04,
        1 => 0.07,
        _ => 0.12,
    };
    let hex = if stage.is_up_leg() {
        UP_COLOR
    } else if stage.is_down_leg() {
        DOWN_COLOR
    } else {
        RANGE_COLOR
    };
    with_alpha(c(hex), alpha)
}

fn stage_accent(stage: MacdVStage) -> Rgba {
    if stage.is_up_leg() {
        c(UP_COLOR)
    } else if stage.is_down_leg() {
        c(DOWN_COLOR)
    } else {
        c(RANGE_COLOR)
    }
}

fn hist_color(state: HistState) -> Rgba {
    match state {
        HistState::UpStrong => with_alpha(c(UP_COLOR), 0.90),
        HistState::UpFading => with_alpha(c(UP_COLOR), 0.42),
        HistState::DownStrong => with_alpha(c(DOWN_COLOR), 0.90),
        HistState::DownFading => with_alpha(c(DOWN_COLOR), 0.42),
    }
}

fn paint_line_segment(
    window: &mut Window,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: f32,
    color: Rgba,
) {
    let mut builder = PathBuilder::stroke(px(width));
    builder.move_to(point(px(x0), px(y0)));
    builder.line_to(point(px(x1), px(y1)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Paints the full MACD-V sub-pane inside `[plot_left, plot_left + plot_width]`
/// × `[top, bottom]`.
#[allow(clippy::too_many_arguments)]
pub fn paint_macdv_pane(
    window: &mut Window,
    cx: &mut App,
    series: &MacdVSeries,
    visible_range: &Range<usize>,
    plot_left: f32,
    plot_width: f32,
    top: f32,
    bottom: f32,
    slot_w: f32,
) {
    let pane_h = (bottom - top).max(1.0);
    let header_h = 16.0_f32.min(pane_h * 0.25);
    let body_top = top + header_h;
    let body_bottom = bottom - 2.0;
    let body_h = (body_bottom - body_top).max(1.0);
    let cfg = &series.config;

    // Top separator rule
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_left), px(top - 3.0)),
            size(px(plot_width), px(1.0)),
        ),
        BORDER,
    ));

    let macdv = series.macdv.get(visible_range.clone()).unwrap_or(&[]);
    let signal = series.signal.get(visible_range.clone()).unwrap_or(&[]);
    let hist = series.hist.get(visible_range.clone()).unwrap_or(&[]);
    let hist_state = series.hist_state.get(visible_range.clone()).unwrap_or(&[]);
    let cross_up = series.cross_up.get(visible_range.clone()).unwrap_or(&[]);
    let cross_down = series.cross_down.get(visible_range.clone()).unwrap_or(&[]);
    let stage = series.stage.get(visible_range.clone()).unwrap_or(&[]);

    // Symmetric Y scale covering at least ±170 so ±150 reference lines always show
    let mut abs_max = 170.0_f64;
    for v in macdv
        .iter()
        .chain(signal.iter())
        .chain(hist.iter())
        .flatten()
    {
        if v.is_finite() {
            abs_max = abs_max.max(v.abs() * 1.12);
        }
    }
    let y_of = |v: f64| -> f32 {
        let clamped = v.clamp(-abs_max, abs_max);
        let frac = (abs_max - clamped) / (2.0 * abs_max);
        body_top + (frac as f32) * body_h
    };
    let y_zero = y_of(0.0);

    // 1. Subtle background shading by lifecycle leg & depth (merged into spans)
    let mut span_start: Option<usize> = None;
    let mut span_stage: Option<MacdVStage> = None;
    for (idx, st_opt) in stage.iter().enumerate() {
        match (span_stage, *st_opt) {
            (Some(prev), Some(curr)) if prev == curr => {}
            (Some(prev), next) => {
                if let Some(s) = span_start {
                    let x0 = plot_left + s as f32 * slot_w;
                    let w = ((idx - s) as f32 * slot_w).max(1.0);
                    window.paint_quad(fill(
                        Bounds::new(point(px(x0), px(body_top)), size(px(w), px(body_h))),
                        stage_tint(prev),
                    ));
                }
                span_start = next.map(|_| idx);
                span_stage = next;
            }
            (None, Some(curr)) => {
                span_start = Some(idx);
                span_stage = Some(curr);
            }
            (None, None) => {}
        }
    }
    if let (Some(s), Some(prev)) = (span_start, span_stage) {
        let x0 = plot_left + s as f32 * slot_w;
        let w = ((stage.len() - s) as f32 * slot_w).max(1.0);
        window.paint_quad(fill(
            Bounds::new(point(px(x0), px(body_top)), size(px(w), px(body_h))),
            stage_tint(prev),
        ));
    }

    // 2. Horizontal reference lines: 0, ±50, ±150, and dotted ±40 (hist extreme)
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_left), px(y_zero)),
            size(px(plot_width), px(1.0)),
        ),
        with_alpha(MUTED, 0.45),
    ));
    for (lvl, alpha) in [
        (cfg.overbought, 0.42),
        (cfg.up_bound, 0.34),
        (cfg.dn_bound, 0.34),
        (cfg.oversold, 0.42),
    ] {
        crate::overlays::paint_dashed_hline(
            window,
            plot_left,
            plot_left + plot_width,
            y_of(lvl),
            1.0,
            4.0,
            4.0,
            with_alpha(MUTED, alpha),
        );
    }
    for lvl in [cfg.hist_extreme, -cfg.hist_extreme] {
        crate::overlays::paint_dashed_hline(
            window,
            plot_left,
            plot_left + plot_width,
            y_of(lvl),
            0.8,
            2.0,
            4.0,
            with_alpha(c(RANGE_COLOR), 0.32),
        );
    }

    // Right-axis labels for reference levels
    for (label, lvl) in [
        ("+150", cfg.overbought),
        ("+50", cfg.up_bound),
        ("0", 0.0),
        ("-50", cfg.dn_bound),
        ("-150", cfg.oversold),
    ] {
        let txt = SharedString::from(label);
        let run = TextRun {
            len: txt.len(),
            font: font("sans-serif"),
            color: MUTED.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(txt, px(8.5), &[run], None);
        let _ = line.paint(
            point(px(plot_left + plot_width + 6.0), px(y_of(lvl) - 5.0)),
            px(10.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    // 3. 4-color histogram columns
    let bar_w = (slot_w * 0.62).max(1.0);
    for (idx, h_opt) in hist.iter().enumerate() {
        let Some(h) = h_opt.filter(|v| v.is_finite()) else {
            continue;
        };
        let st = hist_state
            .get(idx)
            .copied()
            .flatten()
            .unwrap_or(if h > 0.0 {
                HistState::UpStrong
            } else {
                HistState::DownStrong
            });
        let x = plot_left + idx as f32 * slot_w + (slot_w - bar_w) * 0.5;
        let yy = y_of(h);
        window.paint_quad(fill(
            Bounds::new(
                point(px(x), px(yy.min(y_zero))),
                size(px(bar_w), px((yy - y_zero).abs().max(1.0))),
            ),
            hist_color(st),
        ));
    }

    // 4. Signal line (#C9CDD4)
    let mut sig_builder = PathBuilder::stroke(px(1.15));
    let mut sig_started = false;
    let mut has_sig_segs = false;
    for (idx, s_opt) in signal.iter().enumerate() {
        if let Some(s) = s_opt.filter(|v| v.is_finite()) {
            let pt = point(px(plot_left + (idx as f32 + 0.5) * slot_w), px(y_of(s)));
            if sig_started {
                sig_builder.line_to(pt);
                has_sig_segs = true;
            } else {
                sig_builder.move_to(pt);
                sig_started = true;
            }
        } else {
            sig_started = false;
        }
    }
    if has_sig_segs {
        if let Ok(path) = sig_builder.build() {
            window.paint_path(path, c(SIGNAL_COLOR));
        }
    }

    // 5. MACD-V line (colored up/down vs signal)
    let mut prev_pt: Option<(f32, f32)> = None;
    for (idx, m_opt) in macdv.iter().enumerate() {
        if let Some(m) = m_opt.filter(|v| v.is_finite()) {
            let x = plot_left + (idx as f32 + 0.5) * slot_w;
            let y = y_of(m);
            let s = signal.get(idx).copied().flatten().unwrap_or(0.0);
            let col = if m >= s { c(UP_COLOR) } else { c(DOWN_COLOR) };
            if let Some((px0, py0)) = prev_pt {
                paint_line_segment(window, px0, py0, x, y, 1.5, col);
            }
            prev_pt = Some((x, y));
        } else {
            prev_pt = None;
        }
    }

    // 6. Cross dots on the signal line
    let dot_d = 4.6_f32;
    for (idx, sig_opt) in signal.iter().enumerate() {
        let up = cross_up.get(idx).copied().unwrap_or(false);
        let dn = cross_down.get(idx).copied().unwrap_or(false);
        if !up && !dn {
            continue;
        }
        let Some(s) = sig_opt.filter(|v| v.is_finite()) else {
            continue;
        };
        let cx_pt = plot_left + (idx as f32 + 0.5) * slot_w;
        let cy_pt = y_of(s);
        let col = if up { c(UP_COLOR) } else { c(DOWN_COLOR) };
        window.paint_quad(
            fill(
                Bounds::new(
                    point(px(cx_pt - dot_d * 0.5), px(cy_pt - dot_d * 0.5)),
                    size(px(dot_d), px(dot_d)),
                ),
                col,
            )
            .corner_radii(px(dot_d * 0.5)),
        );
    }

    // 7. Compact top header strip inside the pane (live values + lifecycle badge)
    let summary = series.latest_summary();
    let fmt_opt = |v: Option<f64>| {
        v.filter(|x| x.is_finite())
            .map(|x| format!("{x:+.1}"))
            .unwrap_or_else(|| "—".to_string())
    };
    let title = SharedString::from(format!(
        "MACD-V {}/{}/{}/{}  ·  V {}  S {}  H {}",
        cfg.fast_len,
        cfg.slow_len,
        cfg.atr_len,
        cfg.sig_len,
        fmt_opt(summary.macdv),
        fmt_opt(summary.signal),
        fmt_opt(summary.hist),
    ));
    let title_run = TextRun {
        len: title.len(),
        font: font("sans-serif"),
        color: c(SIGNAL_COLOR).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let title_line = window
        .text_system()
        .shape_line(title, px(9.5), &[title_run], None);
    let title_w = f32::from(title_line.width());
    let _ = title_line.paint(
        point(px(plot_left + 4.0), px(top + 2.0)),
        px(12.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );

    // Stage badge pill right next to the title
    let badge_text = SharedString::from(format!("Stage: {}", summary.stage.label()));
    let badge_fg = stage_accent(summary.stage);
    let badge_run = TextRun {
        len: badge_text.len(),
        font: font("sans-serif"),
        color: badge_fg.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let badge_line = window
        .text_system()
        .shape_line(badge_text, px(9.0), &[badge_run], None);
    let badge_w = f32::from(badge_line.width());
    let badge_x = plot_left + 4.0 + title_w + 10.0;
    window.paint_quad(
        fill(
            Bounds::new(
                point(px(badge_x - 4.0), px(top + 1.0)),
                size(px(badge_w + 8.0), px(13.0)),
            ),
            with_alpha(badge_fg, 0.16),
        )
        .corner_radii(px(3.0)),
    );
    let _ = badge_line.paint(
        point(px(badge_x), px(top + 2.0)),
        px(11.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}
