//! Slice 8b: extra chart studies — Gap Fill, Midnight Open, Weekly Open, and
//! Session Pivots — plus IB quadrant / 1.0x-extension toggles and the live
//! StudyStatus pill. All domain math is delegated to `bajang_core::gap_fill`
//! and `bajang_core::levels`; this module only converts bars and paints.

use bajang_core::gap_fill::{compute_latest_gap_fill, GapFillStudy, StudyStatus};
use bajang_core::indicators::OhlcvBar;
use bajang_core::levels::{latest_midnight_open_et, latest_weekly_open, prior_day_pivots};
use bajang_core::patterns::{
    inside_bar_indices, latest_opening_candle_continuation, latest_outside_day,
    OpeningCandleContinuation, OutsideDayResult,
};
use bajang_core::power_hour::{compute_power_hour, PowerHourDay, PowerHourSummary};
use bajang_core::sessions::{compute_session_boxes, SessionBox};
use bajang_core::studies::Outcome;
use bajang_data::Bar;
use gpui::*;

use crate::overlays::{with_alpha, IbOverlay, OverlayToggles, StudyOverlayStyle};
use crate::theme::{c, MUTED, UP_BG, UP_FG, WARN_BG, WARN_FG};

// ---------------------------------------------------------------- palette ---

const GAP_PC_COLOR: Rgba = c(0x94a3b8); // Prior Close (100% fill) — slate
const GAP_75_COLOR: Rgba = c(0xfbbf24); // 75% retracement — amber
const GAP_50_COLOR: Rgba = c(0x60a5fa); // 50% retracement — blue
const GAP_OPEN_COLOR: Rgba = c(0x8b93a7); // Session Open — muted
const MIDNIGHT_COLOR: Rgba = c(0x38bdf8); // Midnight ET open — cyan
const WEEKLY_COLOR: Rgba = c(0xa78bfa); // Weekly open — violet
const PIVOT_PP_COLOR: Rgba = c(0xe7eaf2); // Pivot Point — near-white
const PIVOT_R_COLOR: Rgba = c(0xf87171); // Resistance — red
const PIVOT_S_COLOR: Rgba = c(0x34d399); // Support — green
const ROW_ALT_TAG_BG: Rgba = c(0x171b24); // Axis tag background (CARD)

// -------------------------------------------------------------- conversion ---

/// Converts `bajang_data::Bar` slices into `bajang_core::indicators::OhlcvBar`.
pub fn to_ohlcv_bars(bars: &[Bar]) -> Vec<OhlcvBar> {
    bars.iter()
        .map(|b| OhlcvBar {
            timestamp: b.timestamp,
            open: b.open,
            high: b.high,
            low: b.low,
            close: b.close,
            volume: b.volume,
        })
        .collect()
}

/// Absolute index of the first bar of the latest UTC day in `bars`.
///
/// `bajang_core::gap_fill` reports `filled_*_idx` relative to that first bar;
/// this maps them back onto the full slice. Returns `None` for empty input and
/// `Some(0)` for a single-day slice.
pub fn latest_day_start_idx(bars: &[Bar]) -> Option<usize> {
    let latest_day = bars.iter().map(|b| b.timestamp.div_euclid(86_400)).max()?;
    bars.iter()
        .position(|b| b.timestamp.div_euclid(86_400) == latest_day)
}

// ----------------------------------------------------------------- studies ---

/// The four Slice 8b studies that live on the left Studies rail. Selecting one
/// makes the chart draw ONLY that study's overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraStudy {
    GapFill,
    MidnightOpen,
    WeeklyOpen,
    SessionPivots,
    InsideBars,
    OutsideDay,
    OpeningCandle,
    MarketSessions,
    PowerHour,
}

impl ExtraStudy {
    pub const ALL: [ExtraStudy; 9] = [
        ExtraStudy::GapFill,
        ExtraStudy::MidnightOpen,
        ExtraStudy::WeeklyOpen,
        ExtraStudy::SessionPivots,
        ExtraStudy::InsideBars,
        ExtraStudy::OutsideDay,
        ExtraStudy::OpeningCandle,
        ExtraStudy::MarketSessions,
        ExtraStudy::PowerHour,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExtraStudy::GapFill => "Gap Fill",
            ExtraStudy::MidnightOpen => "Midnight Open",
            ExtraStudy::WeeklyOpen => "Weekly Open",
            ExtraStudy::SessionPivots => "Session Pivots",
            ExtraStudy::InsideBars => "Inside Bars",
            ExtraStudy::OutsideDay => "Outside Day",
            ExtraStudy::OpeningCandle => "Opening Candle",
            ExtraStudy::MarketSessions => "Market Sessions",
            ExtraStudy::PowerHour => "Power Hour",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            ExtraStudy::GapFill => "Gap → prior close retracement",
            ExtraStudy::MidnightOpen => "00:00 ET session open",
            ExtraStudy::WeeklyOpen => "ISO week open",
            ExtraStudy::SessionPivots => "Prior-day PP / R1 / S1 / R2 / S2",
            ExtraStudy::InsideBars => "Contained candle ranges",
            ExtraStudy::OutsideDay => "Prior-day range breaks",
            ExtraStudy::OpeningCandle => "Opening range continuation",
            ExtraStudy::MarketSessions => "Asian / London / NY ranges",
            ExtraStudy::PowerHour => "15:00–16:00 ET breakout",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ExtraStudy::GapFill => "gap-fill",
            ExtraStudy::MidnightOpen => "midnight-open",
            ExtraStudy::WeeklyOpen => "weekly-open",
            ExtraStudy::SessionPivots => "session-pivots",
            ExtraStudy::InsideBars => "inside-bars",
            ExtraStudy::OutsideDay => "outside-day",
            ExtraStudy::OpeningCandle => "opening-candle",
            ExtraStudy::MarketSessions => "market-sessions",
            ExtraStudy::PowerHour => "power-hour",
        }
    }

    pub fn accent(self) -> Rgba {
        match self {
            ExtraStudy::GapFill => GAP_PC_COLOR,
            ExtraStudy::MidnightOpen => MIDNIGHT_COLOR,
            ExtraStudy::WeeklyOpen => WEEKLY_COLOR,
            ExtraStudy::SessionPivots => PIVOT_PP_COLOR,
            ExtraStudy::InsideBars => c(0xfbbf24),
            ExtraStudy::OutsideDay => c(0x38bdf8),
            ExtraStudy::OpeningCandle => c(0x34d399),
            ExtraStudy::MarketSessions => c(0xa78bfa),
            ExtraStudy::PowerHour => c(0xf97316),
        }
    }
}

/// Precomputed extra-study layers for the loaded bars (all optional: each
/// `bajang_core` entry point is safe on empty / single-day slices).
#[derive(Debug, Clone, Default)]
pub struct ExtraStudyData {
    pub gap_fill: Option<GapFillStudy>,
    /// `(bar index, price)` of the latest 00:00 ET open.
    pub midnight_open: Option<(usize, f64)>,
    /// `(bar index, price)` of the latest ISO week's open.
    pub weekly_open: Option<(usize, f64)>,
    pub pivots: Option<bajang_core::levels::SessionPivots>,
    pub inside_bars: Vec<usize>,
    pub outside_day: Option<OutsideDayResult>,
    pub opening_candle: Option<OpeningCandleContinuation>,
    pub session_boxes: Vec<SessionBox>,
    pub power_hour: Option<(Vec<PowerHourDay>, PowerHourSummary)>,
}

impl ExtraStudyData {
    #[cfg(test)]
    pub fn compute(bars: &[Bar]) -> Self {
        Self::compute_with_ib_bars(bars, 12)
    }

    pub fn compute_with_ib_bars(bars: &[Bar], ib_bars: usize) -> Self {
        let ohlcv = to_ohlcv_bars(bars);
        Self {
            gap_fill: compute_latest_gap_fill(&ohlcv),
            midnight_open: latest_midnight_open_et(&ohlcv),
            weekly_open: latest_weekly_open(&ohlcv),
            pivots: prior_day_pivots(&ohlcv),
            inside_bars: inside_bar_indices(&ohlcv),
            outside_day: latest_outside_day(&ohlcv),
            opening_candle: latest_opening_candle_continuation(&ohlcv, ib_bars),
            session_boxes: compute_session_boxes(&ohlcv),
            power_hour: Some(compute_power_hour(&ohlcv)),
        }
    }

    /// Horizontal price levels the chart's y-axis should frame for this study.
    pub fn levels(&self, study: ExtraStudy) -> Vec<f64> {
        match study {
            ExtraStudy::GapFill => self.gap_fill.map(|g| {
                vec![
                    g.prior_close,
                    g.session_open,
                    g.targets.pct_50,
                    g.targets.pct_75,
                    g.targets.pct_100,
                ]
            }),
            ExtraStudy::MidnightOpen => self.midnight_open.map(|(_, p)| vec![p]),
            ExtraStudy::WeeklyOpen => self.weekly_open.map(|(_, p)| vec![p]),
            ExtraStudy::SessionPivots => self.pivots.map(|p| vec![p.pp, p.r1, p.s1, p.r2, p.s2]),
            ExtraStudy::InsideBars => Some(Vec::new()),
            ExtraStudy::OutsideDay => self
                .outside_day
                .map(|d| vec![d.prior_high, d.prior_low, d.high, d.low]),
            ExtraStudy::OpeningCandle => self
                .opening_candle
                .map(|d| vec![d.high, d.low, d.open, d.close]),
            ExtraStudy::MarketSessions => Some(
                self.session_boxes
                    .iter()
                    .flat_map(|b| [b.high, b.low])
                    .collect(),
            ),
            ExtraStudy::PowerHour => self
                .power_hour
                .as_ref()
                .and_then(|(days, _)| days.first())
                .map(|d| {
                    [d.ref_high, d.ref_low, d.ph_high, d.ph_low]
                        .into_iter()
                        .filter(|price| price.is_finite())
                        .collect()
                }),
        }
        .unwrap_or_default()
    }
}

// ----------------------------------------------------------- status pill ---

/// Label + foreground/background colors for the live StudyStatus pill.
pub fn status_meta(status: StudyStatus) -> (&'static str, Rgba, Rgba) {
    match status {
        StudyStatus::InPlay => ("In Play", WARN_FG, WARN_BG),
        StudyStatus::Completed => ("Completed", UP_FG, UP_BG),
        StudyStatus::Forming => ("Forming", c(0x60a5fa), c(0x14243d)),
    }
}

/// Live status of an IB session study derived from the latest overlay.
///
/// - Fixture (illustrative) sessions are historical → `Completed`.
/// - Bars that end inside the IB window → `Forming`.
/// - Otherwise a `NoBreak` outcome is still live → `InPlay`; any break →
///   `Completed`. Returns `None` when there are no bars.
pub fn ib_study_status(overlay: &IbOverlay, bars: &[Bar]) -> Option<StudyStatus> {
    if bars.is_empty() {
        return None;
    }
    if overlay.is_fixture {
        return Some(StudyStatus::Completed);
    }
    if bars.len() < overlay.ib_end_idx {
        return Some(StudyStatus::Forming);
    }
    match overlay.outcome {
        Outcome::NoBreak => Some(StudyStatus::InPlay),
        Outcome::Excluded => None,
        _ => Some(StudyStatus::Completed),
    }
}

// --------------------------------------------------------------- painting ---

/// Small right-axis level tag (background chip + accent edge + label), drawn
/// in the same style as the IB High/Low axis tags.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_axis_tag(
    window: &mut Window,
    cx: &mut App,
    plot_right: f32,
    y: f32,
    axis_width: f32,
    label: SharedString,
    bg: Rgba,
    edge: Rgba,
    text_color: Rgba,
) {
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_right + 1.0), px(y - 7.0)),
            size(px(axis_width - 2.0), px(14.0)),
        ),
        bg,
    ));
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_right + 1.0), px(y - 7.0)),
            size(px(2.0), px(14.0)),
        ),
        edge,
    ));
    let run = TextRun {
        len: label.len(),
        font: font("sans-serif"),
        color: text_color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(label, px(9.5), &[run], None);
    let _ = line.paint(
        point(px(plot_right + 6.0), px(y - 5.5)),
        px(12.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Gap Fill study: Prior Close (100%), 75%, 50% horizontal lines with
/// right-axis tags, a subtle Session Open line, and fill-candle markers once
/// the gap retraces its targets.
#[allow(clippy::too_many_arguments)]
pub fn paint_gap_fill(
    window: &mut Window,
    cx: &mut App,
    study: &GapFillStudy,
    bars: &[Bar],
    visible_range: &std::ops::Range<usize>,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    price_area_h: f32,
    price_axis_width: f32,
    slot_w: f32,
    price_to_y: impl Fn(f64) -> f32,
    format_price_fn: impl Fn(f64) -> String,
) {
    let plot_right = plot_left + plot_width;
    let plot_bottom = plot_top + price_area_h;

    // Horizontal study lines across the full plot width.
    let mut hline = |y: f32, color: Rgba, dash: bool| {
        if y < plot_top || y > plot_bottom {
            return;
        }
        if dash {
            crate::overlays::paint_dashed_hline(
                window, plot_left, plot_right, y, 1.0, 5.0, 4.0, color,
            );
        } else {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(plot_left), px(y - 0.5)),
                    size(px(plot_width), px(1.0)),
                ),
                color,
            ));
        }
    };

    let y_pc = price_to_y(study.targets.pct_100);
    let y_75 = price_to_y(study.targets.pct_75);
    let y_50 = price_to_y(study.targets.pct_50);
    let y_open = price_to_y(study.session_open);

    hline(y_pc, GAP_PC_COLOR, false);
    hline(y_75, with_alpha(GAP_75_COLOR, 0.8), true);
    hline(y_50, with_alpha(GAP_50_COLOR, 0.8), true);
    hline(y_open, with_alpha(GAP_OPEN_COLOR, 0.55), true);

    // Right-axis tags.
    let pc_tag = SharedString::from(format!("PC {}", format_price_fn(study.targets.pct_100)));
    paint_axis_tag(
        window,
        cx,
        plot_right,
        y_pc,
        price_axis_width,
        pc_tag,
        ROW_ALT_TAG_BG,
        GAP_PC_COLOR,
        GAP_PC_COLOR,
    );
    let t75_tag = SharedString::from(format!("75% {}", format_price_fn(study.targets.pct_75)));
    paint_axis_tag(
        window,
        cx,
        plot_right,
        y_75,
        price_axis_width,
        t75_tag,
        ROW_ALT_TAG_BG,
        GAP_75_COLOR,
        GAP_75_COLOR,
    );
    let t50_tag = SharedString::from(format!("50% {}", format_price_fn(study.targets.pct_50)));
    paint_axis_tag(
        window,
        cx,
        plot_right,
        y_50,
        price_axis_width,
        t50_tag,
        ROW_ALT_TAG_BG,
        GAP_50_COLOR,
        GAP_50_COLOR,
    );
    let open_tag = SharedString::from(format!("OPEN {}", format_price_fn(study.session_open)));
    paint_axis_tag(
        window,
        cx,
        plot_right,
        y_open,
        price_axis_width,
        open_tag,
        ROW_ALT_TAG_BG,
        with_alpha(GAP_OPEN_COLOR, 0.7),
        MUTED,
    );

    // Fill-candle markers: `filled_*_idx` are relative to the first bar of the
    // latest UTC day; map them onto absolute bar indices.
    let Some(day_start) = latest_day_start_idx(bars) else {
        return;
    };
    let mut marker = |rel_idx: Option<usize>, color: Rgba| {
        let Some(rel) = rel_idx else { return };
        let abs = day_start + rel;
        if !visible_range.contains(&abs) || abs >= bars.len() {
            return;
        }
        let vis_i = abs - visible_range.start;
        let cx_pos = plot_left + (vis_i as f32 + 0.5) * slot_w;
        let bar = &bars[abs];
        // Gap Up fills downward (mark at the low); Gap Down fills upward
        // (mark at the high); Flat is already completed.
        let y = match study.direction {
            bajang_core::gap_fill::GapDirection::Up => price_to_y(bar.low) + 9.0,
            _ => price_to_y(bar.high) - 9.0,
        };
        let y = y.clamp(plot_top + 2.0, plot_bottom - 2.0);
        window.paint_quad(fill(
            Bounds::new(point(px(cx_pos - 4.0), px(y - 4.0)), size(px(8.0), px(8.0))),
            color,
        ));
        window.paint_quad(fill(
            Bounds::new(point(px(cx_pos - 2.0), px(y - 2.0)), size(px(4.0), px(4.0))),
            c(0x0b0e14),
        ));
    };
    marker(study.filled_75_idx, GAP_75_COLOR);
    marker(study.filled_100_idx, UP_FG);
}

/// Midnight Open study: subtle 00:00 ET horizontal line + right-axis tag, and
/// a vertical start marker on the bar where midnight ET fell.
#[allow(clippy::too_many_arguments)]
pub fn paint_midnight_open(
    window: &mut Window,
    cx: &mut App,
    bar_idx: usize,
    price: f64,
    visible_range: &std::ops::Range<usize>,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    price_area_h: f32,
    price_axis_width: f32,
    slot_w: f32,
    price_to_y: impl Fn(f64) -> f32,
    format_price_fn: impl Fn(f64) -> String,
) {
    let plot_right = plot_left + plot_width;
    let plot_bottom = plot_top + price_area_h;
    let y = price_to_y(price);
    if y >= plot_top && y <= plot_bottom {
        crate::overlays::paint_dashed_hline(
            window,
            plot_left,
            plot_right,
            y,
            1.0,
            5.0,
            4.0,
            with_alpha(MIDNIGHT_COLOR, 0.75),
        );
        let tag = SharedString::from(format!("MID {}", format_price_fn(price)));
        paint_axis_tag(
            window,
            cx,
            plot_right,
            y,
            price_axis_width,
            tag,
            ROW_ALT_TAG_BG,
            MIDNIGHT_COLOR,
            MIDNIGHT_COLOR,
        );
    }

    // Vertical start marker at the midnight bar.
    if visible_range.contains(&bar_idx) {
        let vis_i = bar_idx - visible_range.start;
        let x = plot_left + (vis_i as f32 + 0.5) * slot_w;
        window.paint_quad(fill(
            Bounds::new(point(px(x), px(plot_top)), size(px(1.0), px(price_area_h))),
            with_alpha(MIDNIGHT_COLOR, 0.30),
        ));
        window.paint_quad(fill(
            Bounds::new(point(px(x - 3.0), px(plot_top)), size(px(7.0), px(3.0))),
            MIDNIGHT_COLOR,
        ));
    }
}

/// Weekly Open study: horizontal line from the latest ISO week start's open
/// plus a right-axis tag.
#[allow(clippy::too_many_arguments)]
pub fn paint_weekly_open(
    window: &mut Window,
    cx: &mut App,
    _bar_idx: usize,
    price: f64,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    plot_bottom: f32,
    price_axis_width: f32,
    price_to_y: impl Fn(f64) -> f32,
    format_price_fn: impl Fn(f64) -> String,
) {
    let plot_right = plot_left + plot_width;
    let y = price_to_y(price);
    if y < plot_top || y > plot_bottom {
        return;
    }
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_left), px(y - 0.5)),
            size(px(plot_width), px(1.25)),
        ),
        with_alpha(WEEKLY_COLOR, 0.85),
    ));
    let tag = SharedString::from(format!("WK {}", format_price_fn(price)));
    paint_axis_tag(
        window,
        cx,
        plot_right,
        y,
        price_axis_width,
        tag,
        ROW_ALT_TAG_BG,
        WEEKLY_COLOR,
        WEEKLY_COLOR,
    );
}

/// Session Pivots study: PP / R1 / S1 / R2 / S2 lines with subtle colors and
/// right-axis tags.
#[allow(clippy::too_many_arguments)]
pub fn paint_session_pivots(
    window: &mut Window,
    cx: &mut App,
    pivots: &bajang_core::levels::SessionPivots,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    plot_bottom: f32,
    price_axis_width: f32,
    price_to_y: impl Fn(f64) -> f32,
    format_price_fn: impl Fn(f64) -> String,
) {
    let plot_right = plot_left + plot_width;
    let levels = [
        ("PP", pivots.pp, PIVOT_PP_COLOR, false),
        ("R1", pivots.r1, PIVOT_R_COLOR, true),
        ("R2", pivots.r2, PIVOT_R_COLOR, true),
        ("S1", pivots.s1, PIVOT_S_COLOR, true),
        ("S2", pivots.s2, PIVOT_S_COLOR, true),
    ];
    for (tag_text, price, color, dashed) in levels {
        let y = price_to_y(price);
        if y < plot_top || y > plot_bottom {
            continue;
        }
        if dashed {
            crate::overlays::paint_dashed_hline(
                window,
                plot_left,
                plot_right,
                y,
                1.0,
                5.0,
                4.0,
                with_alpha(color, 0.7),
            );
        } else {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(plot_left), px(y - 0.5)),
                    size(px(plot_width), px(1.25)),
                ),
                with_alpha(color, 0.9),
            ));
        }
        let tag = SharedString::from(format!("{tag_text} {}", format_price_fn(price)));
        paint_axis_tag(
            window,
            cx,
            plot_right,
            y,
            price_axis_width,
            tag,
            ROW_ALT_TAG_BG,
            color,
            color,
        );
    }
}

/// IB extras (shown when a session study is active): subtle 25% / 50% / 75%
/// midlines inside the IB range ("Quadrants") and ±1.0× IB-width projection
/// lines beyond IB High/Low ("1.0x Ext").
#[allow(clippy::too_many_arguments)]
pub fn paint_ib_quadrants_and_ext(
    window: &mut Window,
    overlays: &[IbOverlay],
    visible_range: &std::ops::Range<usize>,
    toggles: &OverlayToggles,
    style: &StudyOverlayStyle,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    price_area_h: f32,
    slot_w: f32,
    price_to_y: impl Fn(f64) -> f32,
) {
    if !toggles.quadrants && !toggles.ext_1x {
        return;
    }
    let plot_right = plot_left + plot_width;
    let plot_bottom = plot_top + price_area_h;

    for ov in overlays {
        if ov.session_end_idx <= visible_range.start || ov.ib_start_idx >= visible_range.end {
            continue;
        }
        let vis_start = ov.ib_start_idx.saturating_sub(visible_range.start);
        let vis_end = ov
            .session_end_idx
            .saturating_sub(visible_range.start)
            .min(visible_range.len());
        let x1 = (plot_left + vis_start as f32 * slot_w).clamp(plot_left, plot_right);
        let x2 = (plot_left + vis_end as f32 * slot_w).clamp(plot_left, plot_right);
        if x2 <= x1 {
            continue;
        }
        let width = ov.ib_high - ov.ib_low;

        if toggles.quadrants {
            for frac in [0.25_f64, 0.50, 0.75] {
                let y = price_to_y(ov.ib_low + width * frac);
                if y >= plot_top && y <= plot_bottom {
                    crate::overlays::paint_dashed_hline(
                        window,
                        x1,
                        x2,
                        y,
                        1.0,
                        3.0,
                        4.0,
                        with_alpha(style.ext_color, 0.35),
                    );
                }
            }
        }

        if toggles.ext_1x {
            for price in [ov.ib_high + width, ov.ib_low - width] {
                let y = price_to_y(price);
                if y >= plot_top && y <= plot_bottom {
                    crate::overlays::paint_dashed_hline(
                        window,
                        x1,
                        x2,
                        y,
                        1.0,
                        6.0,
                        4.0,
                        with_alpha(style.ext_color, 0.60),
                    );
                }
            }
        }
    }
}

// ------------------------------------------------------------------ tests ---

#[cfg(test)]
mod tests {
    use super::*;

    // 2025-01-02T00:00:00Z == day 20090.
    const DAY: i64 = 86_400;
    const BASE: i64 = 20_090 * DAY;

    fn bar(day_offset: i64, secs_of_day: i64, o: f64, h: f64, l: f64, c: f64) -> Bar {
        Bar {
            timestamp: BASE + day_offset * DAY + secs_of_day,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: 100.0,
        }
    }

    #[::core::prelude::v1::test]
    fn inside_bars_wrapper_handles_empty_and_short_slices() {
        assert!(ExtraStudyData::compute(&[]).inside_bars.is_empty());
        let one = [Bar {
            timestamp: 0,
            open: 1.0,
            high: 2.0,
            low: 0.0,
            close: 1.0,
            volume: 0.0,
        }];
        assert!(ExtraStudyData::compute(&one).inside_bars.is_empty());
    }

    #[::core::prelude::v1::test]
    fn outside_day_wrapper_handles_empty_and_short_slices() {
        assert!(ExtraStudyData::compute(&[]).outside_day.is_none());
        let one = [Bar {
            timestamp: 0,
            open: 1.0,
            high: 2.0,
            low: 0.0,
            close: 1.0,
            volume: 0.0,
        }];
        assert!(ExtraStudyData::compute(&one).outside_day.is_none());
    }

    #[::core::prelude::v1::test]
    fn opening_candle_wrapper_handles_empty_and_short_slices() {
        assert!(ExtraStudyData::compute(&[]).opening_candle.is_none());
        let one = [Bar {
            timestamp: 0,
            open: 1.0,
            high: 2.0,
            low: 0.0,
            close: 1.0,
            volume: 0.0,
        }];
        assert_eq!(
            ExtraStudyData::compute(&one)
                .opening_candle
                .map(|o| o.status),
            Some(StudyStatus::Forming)
        );
    }

    #[::core::prelude::v1::test]
    fn market_sessions_wrapper_handles_empty_and_multiple_sessions() {
        assert!(ExtraStudyData::compute(&[]).session_boxes.is_empty());
        let bars = vec![
            bar(0, 60 * 60, 10.0, 12.0, 9.0, 11.0),
            bar(0, 8 * 60 * 60, 11.0, 14.0, 10.0, 13.0),
            bar(0, 15 * 60 * 60, 13.0, 16.0, 12.0, 15.0),
        ];
        let data = ExtraStudyData::compute(&bars);
        assert_eq!(data.session_boxes.len(), 3);
        assert_eq!(
            data.session_boxes[0].session,
            bajang_core::sessions::MarketSession::Asian
        );
        assert_eq!(
            data.session_boxes[1].session,
            bajang_core::sessions::MarketSession::London
        );
        assert_eq!(
            data.session_boxes[2].session,
            bajang_core::sessions::MarketSession::NewYork
        );
        assert_eq!(data.levels(ExtraStudy::MarketSessions).len(), 6);
    }

    #[::core::prelude::v1::test]
    fn ohlcv_conversion_maps_every_field() {
        let bars = vec![bar(0, 0, 100.0, 105.0, 99.0, 104.0)];
        let ohlcv = to_ohlcv_bars(&bars);
        assert_eq!(ohlcv.len(), 1);
        assert_eq!(ohlcv[0].timestamp, bars[0].timestamp);
        assert_eq!(ohlcv[0].open, 100.0);
        assert_eq!(ohlcv[0].high, 105.0);
        assert_eq!(ohlcv[0].low, 99.0);
        assert_eq!(ohlcv[0].close, 104.0);
        assert_eq!(ohlcv[0].volume, 100.0);
        assert!(to_ohlcv_bars(&[]).is_empty());
    }

    #[::core::prelude::v1::test]
    fn latest_day_start_idx_handles_empty_and_single_day() {
        assert_eq!(latest_day_start_idx(&[]), None);

        let single = vec![bar(0, 3_600, 1.0, 2.0, 0.5, 1.5)];
        assert_eq!(latest_day_start_idx(&single), Some(0));

        let two_days = vec![
            bar(0, 18 * 3_600, 1.0, 2.0, 0.5, 1.5),
            bar(1, 0, 1.6, 2.2, 1.4, 2.0),
            bar(1, 3_600, 2.0, 2.5, 1.8, 2.3),
        ];
        assert_eq!(latest_day_start_idx(&two_days), Some(1));
    }

    #[::core::prelude::v1::test]
    fn extra_study_data_is_safe_on_empty_and_single_day_slices() {
        // Empty slice: everything is None, no panics.
        let empty = ExtraStudyData::compute(&[]);
        assert!(empty.gap_fill.is_none());
        assert!(empty.midnight_open.is_none());
        assert!(empty.weekly_open.is_none());
        assert!(empty.pivots.is_none());
        assert!(empty.levels(ExtraStudy::GapFill).is_empty());

        // Single UTC day: gap fill and pivots need a prior day, so they are
        // None; midnight (05:00 UTC == 00:00 EST in January) and weekly open
        // still resolve.
        let one_day = vec![
            bar(0, 5 * 3_600, 3_300.0, 3_350.0, 3_290.0, 3_340.0),
            bar(0, 6 * 3_600, 3_340.0, 3_360.0, 3_330.0, 3_355.0),
            bar(0, 20 * 3_600, 3_355.0, 3_370.0, 3_345.0, 3_365.0),
        ];
        let data = ExtraStudyData::compute(&one_day);
        assert!(data.gap_fill.is_none());
        assert!(data.pivots.is_none());
        let (mid_idx, mid_price) = data.midnight_open.expect("midnight open on first bar");
        assert_eq!(mid_idx, 0);
        assert_eq!(mid_price, 3_300.0);
        assert!(data.weekly_open.is_some());
        let weekly = data.levels(ExtraStudy::WeeklyOpen);
        assert_eq!(weekly.len(), 1);

        // Two days: gap fill appears; filled indices map onto the slice via
        // latest_day_start_idx.
        let two_days = vec![
            bar(0, 20 * 3_600, 3_300.0, 3_320.0, 3_280.0, 3_310.0), // prior day close 3310
            bar(1, 5 * 3_600, 3_340.0, 3_345.0, 3_330.0, 3_338.0),  // gap up open
            bar(1, 6 * 3_600, 3_338.0, 3_342.0, 3_305.0, 3_308.0),  // fills 100%
        ];
        let data = ExtraStudyData::compute(&two_days);
        let gap = data.gap_fill.expect("gap fill across two days");
        assert_eq!(gap.filled_100_idx, Some(1));
        let day_start = latest_day_start_idx(&two_days).unwrap();
        assert_eq!(day_start + gap.filled_100_idx.unwrap(), 2);
        assert_eq!(data.levels(ExtraStudy::GapFill).len(), 5);
        assert_eq!(data.levels(ExtraStudy::SessionPivots).len(), 5);
    }

    #[::core::prelude::v1::test]
    fn power_hour_data_handles_empty_and_dst_seasons() {
        let empty = ExtraStudyData::compute(&[]);
        let (days, summary) = empty.power_hour.expect("computed empty result");
        assert!(days.is_empty());
        assert_eq!(summary.total_days, 0);

        // March is EDT (13:30 UTC reference start); December is EST
        // (14:30 UTC reference start). Each sample includes a PH bar.
        let bars = vec![
            Bar {
                timestamp: 1_773_063_000,
                open: 10.0,
                high: 12.0,
                low: 8.0,
                close: 10.0,
                volume: 1.0,
            },
            Bar {
                timestamp: 1_773_083_400,
                open: 10.0,
                high: 13.0,
                low: 9.0,
                close: 12.0,
                volume: 1.0,
            },
            Bar {
                timestamp: 1_797_345_000,
                open: 20.0,
                high: 22.0,
                low: 18.0,
                close: 20.0,
                volume: 1.0,
            },
            Bar {
                timestamp: 1_797_366_000,
                open: 20.0,
                high: 23.0,
                low: 19.0,
                close: 21.0,
                volume: 1.0,
            },
        ];
        let (days, summary) = ExtraStudyData::compute(&bars)
            .power_hour
            .expect("power-hour result");
        assert_eq!(summary.total_days, 2);
        let latest = days.first().expect("latest DST sample");
        assert_eq!(latest.ref_high, 22.0);
        assert_eq!(latest.ref_low, 18.0);
        assert_eq!(latest.ph_high, 23.0);
        assert_eq!(latest.ph_low, 19.0);
    }
}
