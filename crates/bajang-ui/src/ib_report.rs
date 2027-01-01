//! Initial Balance Reports — Formation Order, Retest & Extensions,
//! Opening Candle Continuation, and Extension Levels (-4.0R → +4.0R).
//!
//! Renders all 4 reports stacked vertically inside the scrollable
//! `Initial Balance` workspace using strictly Bàjāng `theme.rs` palette tokens.

use std::sync::Arc;

use bajang_core::ib_stats::{
    compute_ib_continuation_report_for_weekdays, compute_ib_formation_report_for_weekdays,
    compute_ib_levels_report_for_weekdays, compute_ib_retest_extension_report_for_weekdays,
    format_date_key, BreakRule, BreakSide, ContinuationBucket, FormationOrderBucket,
    FormationOrderOutcomeStats, IbContinuationReport, IbFormationOrder, IbLatestSession,
    IbLevelsReport, IbOutcome, IbRetestExtensionReport, IbSession, RetestExtensionBucket,
};
use bajang_core::indicators::OhlcvBar;
use bajang_data::fortress::{discover_fortress_assets, StatsWindow};
use gpui::{deferred, div, prelude::*, px, ClickEvent, Div, FontWeight, MouseButton, Rgba};

use crate::theme::{
    ACCENT, ACCENT_DARK, BG, BORDER, CARD, DOWN_BG, DOWN_FG, MAROON, MUTED, NEUTRAL_BG, NEUTRAL_FG,
    ROW_ALT, SCREENED_FG, TEXT, UP_BG, UP_FG, WARN_BG, WARN_FG,
};

/// One of the 4 post-break scenario buckets shown in IB Report #2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetestScenario {
    #[default]
    BullishUp,
    BearishDown,
    BearishUp,
    BullishDown,
}

impl RetestScenario {
    pub const ALL: &'static [Self] = &[
        Self::BullishUp,
        Self::BearishDown,
        Self::BearishUp,
        Self::BullishDown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::BullishUp => "Bullish IB → Up Break",
            Self::BearishDown => "Bearish IB → Down Break",
            Self::BearishUp => "Bearish IB → Up Break",
            Self::BullishDown => "Bullish IB → Down Break",
        }
    }

    pub fn formation_order(self) -> IbFormationOrder {
        match self {
            Self::BullishUp | Self::BullishDown => IbFormationOrder::LowFirst,
            Self::BearishDown | Self::BearishUp => IbFormationOrder::HighFirst,
        }
    }

    pub fn break_side(self) -> BreakSide {
        match self {
            Self::BullishUp | Self::BearishUp => BreakSide::Up,
            Self::BearishDown | Self::BullishDown => BreakSide::Down,
        }
    }

    pub fn accent_color(self) -> Rgba {
        match self {
            Self::BullishUp => UP_FG,
            Self::BearishDown => DOWN_FG,
            Self::BearishUp => WARN_FG,
            Self::BullishDown => SCREENED_FG,
        }
    }
}

/// Fixed IB duration options in M5 bars (`15m | 30m | 60m | 90m | 120m`).
pub const REPORT_IB_DURATIONS: &[usize] = &[3, 6, 12, 18, 24];

/// Default IB duration in M5 bars (`60m`).
pub const DEFAULT_IB_BARS: usize = 12;

/// Formats an IB duration in M5 bars as `IB{bars} · {mins}m` (e.g. `12` → `"IB12 · 60m"`).
pub fn format_ib_duration(ib_bars: usize) -> String {
    let bars = ib_bars.clamp(1, 25);
    format!("IB{bars} · {}m", bars * 5)
}

/// Single horizontal bar row used in IB Report #2 (`Post-Break Retest` / `Extension Hit Rate`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalBarSpec {
    pub label: &'static str,
    pub count: usize,
    pub pct: f64,
    pub color: Rgba,
}

/// Builds the 6 ordered post-break retest bars for Report #2.
///
/// The top-to-bottom spatial order is strictly fixed across ALL 4 scenarios:
/// `No Retest`, `IBH`, `0.75`, `0.50`, `0.25`, `IBL`.
///
/// The broken edge is highlighted: `IBH` in Green (`UP_FG`) on `BreakSide::Up`,
/// `IBL` in Maroon (`MAROON`) on `BreakSide::Down`.
pub fn build_retest_bars(
    bucket: RetestExtensionBucket,
    break_side: BreakSide,
) -> [HorizontalBarSpec; 6] {
    let (ibh_count, ibh_pct, ibh_color, q75_count, q75_pct, q25_count, q25_pct, ibl_count, ibl_pct, ibl_color) =
        match break_side {
            BreakSide::Up => (
                bucket.retest_100,
                bucket.retest_100_pct(),
                UP_FG,
                bucket.retest_75,
                bucket.retest_75_pct(),
                bucket.retest_25,
                bucket.retest_25_pct(),
                bucket.retest_opposite,
                bucket.retest_opposite_pct(),
                MUTED,
            ),
            BreakSide::Down => (
                bucket.retest_opposite,
                bucket.retest_opposite_pct(),
                MUTED,
                bucket.retest_25,
                bucket.retest_25_pct(),
                bucket.retest_75,
                bucket.retest_75_pct(),
                bucket.retest_100,
                bucket.retest_100_pct(),
                MAROON,
            ),
        };
    [
        HorizontalBarSpec {
            label: "No Retest",
            count: bucket.no_retest,
            pct: bucket.no_retest_pct(),
            color: MUTED,
        },
        HorizontalBarSpec {
            label: "IBH",
            count: ibh_count,
            pct: ibh_pct,
            color: ibh_color,
        },
        HorizontalBarSpec {
            label: "0.75",
            count: q75_count,
            pct: q75_pct,
            color: SCREENED_FG,
        },
        HorizontalBarSpec {
            label: "0.50",
            count: bucket.retest_50,
            pct: bucket.retest_50_pct(),
            color: WARN_FG,
        },
        HorizontalBarSpec {
            label: "0.25",
            count: q25_count,
            pct: q25_pct,
            color: DOWN_FG,
        },
        HorizontalBarSpec {
            label: "IBL",
            count: ibl_count,
            pct: ibl_pct,
            color: ibl_color,
        },
    ]
}

/// Builds the 4 ordered post-break extension bars for Report #2.
///
/// Bullish (`Up Break`) extensions are colored Green (`UP_FG`); bearish
/// (`Down Break`) extensions are colored Maroon (`MAROON`).
pub fn build_extension_bars(
    bucket: RetestExtensionBucket,
    break_side: BreakSide,
) -> [HorizontalBarSpec; 4] {
    let (labels, color) = match break_side {
        BreakSide::Up => (["+0.5R", "+1.0R", "+1.5R", "+2.0R"], UP_FG),
        BreakSide::Down => (["-0.5R", "-1.0R", "-1.5R", "-2.0R"], MAROON),
    };
    [
        HorizontalBarSpec {
            label: labels[0],
            count: bucket.ext_05,
            pct: bucket.ext_05_pct(),
            color,
        },
        HorizontalBarSpec {
            label: labels[1],
            count: bucket.ext_10,
            pct: bucket.ext_10_pct(),
            color,
        },
        HorizontalBarSpec {
            label: labels[2],
            count: bucket.ext_15,
            pct: bucket.ext_15_pct(),
            color,
        },
        HorizontalBarSpec {
            label: labels[3],
            count: bucket.ext_20,
            pct: bucket.ext_20_pct(),
            color,
        },
    ]
}

/// Formats the `Settings` footer for IB Report #2 (`Retest & Extensions`).
pub fn format_retest_settings_footer(
    ib_bars: usize,
    session: IbSession,
    break_rule: BreakRule,
    weekdays: &[bool; 5],
    report: &IbRetestExtensionReport,
    scenario: RetestScenario,
) -> String {
    let range = format_date_range(report.first_date_key, report.last_date_key);
    let days = format_active_days(weekdays);
    let scenario_total = report
        .bucket(scenario.formation_order(), scenario.break_side())
        .total;
    format!(
        "{} · {} · {} · Days: {days} · {range} · {} scenario sessions ({} total)",
        format_ib_duration(ib_bars),
        session.label(),
        break_rule.label(),
        scenario_total,
        report.overall_total
    )
}

/// Formats a horizontal bar's value readout (`"42.3% (17)"`).
pub fn format_bar_value(pct: f64, count: usize) -> String {
    format!("{} ({count})", format_pct(pct))
}

/// Minimum segment height percentage required to display an inline `%` label.
pub const INLINE_PCT_THRESHOLD: f64 = 10.0;

/// Builds the 4 ordered segments for a Continuation stacked bar:
/// `Continued` → `Reversed` → `Flat` (+ unused 4th slot so it reuses `compute_segment_heights`).
pub fn build_continuation_segments(
    bucket: ContinuationBucket,
    is_bullish: bool,
) -> [SegmentSpec; 4] {
    let continued_color = if is_bullish { UP_FG } else { DOWN_FG };
    [
        SegmentSpec {
            label: "Continued",
            count: bucket.continued,
            pct: bucket.continued_pct(),
            color: continued_color,
        },
        SegmentSpec {
            label: "Reversed",
            count: bucket.reversed,
            pct: bucket.reversed_pct(),
            color: MUTED,
        },
        SegmentSpec {
            label: "Flat",
            count: bucket.flat,
            pct: bucket.flat_pct(),
            color: NEUTRAL_FG,
        },
        SegmentSpec {
            label: "",
            count: 0,
            pct: 0.0,
            color: NEUTRAL_FG,
        },
    ]
}

/// Formats an IB extension multiple label (e.g. `-4.0` → `"-4.0"`, `0.5` → `"+0.5"`).
pub fn format_level_label(multiple: f64) -> String {
    if multiple >= 0.0 {
        format!("+{multiple:.1}")
    } else {
        format!("{multiple:.1}")
    }
}

/// Formats a civil day key compactly as `MM-DD` for the `Last 5 Sessions` pill strip.
pub fn format_short_date(date_key: i64) -> String {
    let full = format_date_key(date_key);
    if full.len() >= 10 {
        full[5..10].to_string()
    } else {
        full
    }
}

/// Formats the `Settings` footer for the `Continuation` tab.
pub fn format_continuation_settings_footer(
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    report: &IbContinuationReport,
) -> String {
    let range = format_date_range(report.first_date_key, report.last_date_key);
    let days = format_active_days(weekdays);
    format!(
        "{} · {} · Days: {days} · {range} · {} sessions",
        format_ib_duration(ib_bars),
        session.label(),
        report.overall_total
    )
}

/// Formats the `Settings` footer for the `Levels` (`-4.0R..+4.0R`) tab.
pub fn format_levels_settings_footer(
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    report: &IbLevelsReport,
) -> String {
    let range = format_date_range(report.first_date_key, report.last_date_key);
    let days = format_active_days(weekdays);
    format!(
        "{} · {} · Days: {days} · {range} · {} sessions · Cumulative hit rate after IB close",
        format_ib_duration(ib_bars),
        session.label(),
        report.total_sessions
    )
}

/// Fixed vertical bar height in pixels for the 100%-stacked formation-order chart.
const BAR_HEIGHT_PX: f32 = 240.0;

/// Maximum bar height in pixels for the symmetric `-4.0R..+4.0R` histogram.
const HISTOGRAM_HEIGHT_PX: f32 = 200.0;

/// Fixed window options shown in the compact report control row.
pub const REPORT_WINDOWS: &[StatsWindow] = &[
    StatsWindow::SixMonths,
    StatsWindow::OneYear,
    StatsWindow::ThreeYears,
    StatsWindow::All,
];

/// Fixed session options shown in the compact report control row.
pub const REPORT_SESSIONS: &[IbSession] =
    &[IbSession::Asian, IbSession::London, IbSession::NewYork];

/// Fixed weekday labels (`Mon`–`Fri`) matching the `[bool; 5]` filter mask order.
pub const REPORT_WEEKDAY_LABELS: [&str; 5] = ["Mon", "Tue", "Wed", "Thu", "Fri"];

/// Formats the active weekday mask for the `Settings` footer.
pub fn format_active_days(weekdays: &[bool; 5]) -> String {
    if weekdays.iter().all(|&on| on) {
        return "All (Mon–Fri)".to_string();
    }
    let active: Vec<&str> = REPORT_WEEKDAY_LABELS
        .iter()
        .enumerate()
        .filter_map(|(i, &label)| weekdays[i].then_some(label))
        .collect();
    if active.is_empty() {
        "None".to_string()
    } else {
        active.join(", ")
    }
}

/// Single outcome segment within a 100%-stacked formation-order vertical bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentSpec {
    pub label: &'static str,
    pub count: usize,
    pub pct: f64,
    pub color: Rgba,
}

/// Builds the 4 ordered segments for a stacked bar:
/// `Up Break` → `Down Break` → `Double Break` → `No Break`.
///
/// The array is returned in top-to-bottom visual stack order.
pub fn build_stacked_segments(bucket: FormationOrderBucket) -> [SegmentSpec; 4] {
    [
        SegmentSpec {
            label: "Up Break",
            count: bucket.single_up,
            pct: bucket.single_up_pct(),
            color: UP_FG,
        },
        SegmentSpec {
            label: "Down Break",
            count: bucket.single_down,
            pct: bucket.single_down_pct(),
            color: DOWN_FG,
        },
        SegmentSpec {
            label: "Double Break",
            count: bucket.double_break,
            pct: bucket.double_break_pct(),
            color: WARN_FG,
        },
        SegmentSpec {
            label: "No Break",
            count: bucket.no_break,
            pct: bucket.no_break_pct(),
            color: NEUTRAL_FG,
        },
    ]
}

/// Minimum rendered height in pixels for any non-zero segment.
const MIN_SEG_HEIGHT_PX: f32 = 2.0;

/// Computes exact pixel heights for the 4 stacked segments so that non-zero
/// segments stay visible (at least `MIN_SEG_HEIGHT_PX`) while the total height
/// always equals `total_height` (reclaiming any extra pixels from the largest
/// segment). Returns all zeros when every segment is empty.
pub fn compute_segment_heights(segments: &[SegmentSpec; 4], total_height: f32) -> [f32; 4] {
    let mut heights = [0.0f32; 4];
    let mut largest_idx: Option<usize> = None;
    for (i, seg) in segments.iter().enumerate() {
        if seg.count == 0 || seg.pct <= 0.0 || !seg.pct.is_finite() {
            continue;
        }
        heights[i] = total_height * (seg.pct as f32 / 100.0);
        if largest_idx.is_none_or(|best| heights[i] > heights[best]) {
            largest_idx = Some(i);
        }
    }
    let Some(largest) = largest_idx else {
        return heights;
    };
    for (i, h) in heights.iter_mut().enumerate() {
        if i != largest && *h > 0.0 && *h < MIN_SEG_HEIGHT_PX {
            *h = MIN_SEG_HEIGHT_PX;
        }
    }
    let others: f32 = heights
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != largest)
        .map(|(_, h)| *h)
        .sum();
    heights[largest] = (total_height - others).max(0.0);
    heights
}

/// Returns `true` when a segment is tall enough to show an inline percentage label.
pub fn should_show_inline_pct(pct: f64) -> bool {
    pct.is_finite() && pct >= INLINE_PCT_THRESHOLD
}

/// Formats a percentage cleanly with one decimal place (guards NaN/inf).
pub fn format_pct(pct: f64) -> String {
    if !pct.is_finite() {
        "0.0%".to_string()
    } else {
        format!("{pct:.1}%")
    }
}

/// Formats an IB range size compactly for the `Latest Session` strip.
pub fn format_ib_size(range: f64) -> String {
    if !range.is_finite() || range <= 0.0 {
        "—".to_string()
    } else if range < 0.1 {
        format!("{range:.5}")
    } else if range < 10.0 {
        format!("{range:.4}")
    } else {
        format!("{range:.2}")
    }
}

/// Short label for `StatsWindow` pills (`6m | 1y | 3y | All`).
pub fn window_short_label(window: StatsWindow) -> &'static str {
    match window {
        StatsWindow::SixMonths => "6m",
        StatsWindow::OneYear => "1y",
        StatsWindow::ThreeYears => "3y",
        StatsWindow::All => "All",
    }
}

/// Formats a date range from optional civil day keys.
pub fn format_date_range(first: Option<i64>, last: Option<i64>) -> String {
    match (first, last) {
        (Some(f), Some(l)) => format!("{} → {}", format_date_key(f), format_date_key(l)),
        _ => "—".to_string(),
    }
}

/// Formats the compact `Settings` footer displayed under the stacked bar chart.
pub fn format_settings_footer(
    ib_bars: usize,
    session: IbSession,
    break_rule: BreakRule,
    weekdays: &[bool; 5],
    stats: &FormationOrderOutcomeStats,
) -> String {
    let range = format_date_range(stats.first_date_key, stats.last_date_key);
    let days = format_active_days(weekdays);
    format!(
        "{} · {} · {} · Days: {days} · {range} · {} sessions",
        format_ib_duration(ib_bars),
        session.label(),
        break_rule.label(),
        stats.overall_total
    )
}

/// Self-contained UI state for Initial Balance Reports.
///
/// Loaded bars are held behind `Arc` so flipping `By Close | By Wick`,
/// `IB Duration`, `Session`, scenarios, or weekday pills recomputes
/// without cloning bar vectors on render.
pub struct IbReportState {
    pub scenario: RetestScenario,
    pub asset_idx: usize,
    pub ib_bars: usize,
    pub session: IbSession,
    pub window: StatsWindow,
    pub break_rule: BreakRule,
    /// Active trading weekdays `[Mon, Tue, Wed, Thu, Fri]`. Defaults to all ON.
    pub weekdays: [bool; 5],
    pub ticker_menu_open: bool,
    pub duration_menu_open: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Last loaded `(asset_idx, window)` pair for the currently stored `bars`.
    pub loaded_key: Option<(usize, StatsWindow)>,
    pub bars: Option<Arc<Vec<OhlcvBar>>>,
    /// Cached Report #1 matching `(loaded_key, session, ib_bars, break_rule, weekdays)`.
    pub report: Option<FormationOrderOutcomeStats>,
    /// Cached Report #2 matching `(loaded_key, session, ib_bars, break_rule, weekdays)`.
    pub retest_report: Option<IbRetestExtensionReport>,
    /// Cached `Continuation` report matching `(loaded_key, session, ib_bars, weekdays)`.
    pub continuation_report: Option<IbContinuationReport>,
    /// Cached `Levels` report matching `(loaded_key, session, ib_bars, weekdays)`.
    pub levels_report: Option<IbLevelsReport>,
    pub report_key: Option<(usize, StatsWindow, IbSession, usize, BreakRule, [bool; 5])>,
    pub fetch_gen: u64,
}

impl Default for IbReportState {
    fn default() -> Self {
        Self {
            scenario: RetestScenario::BullishUp,
            asset_idx: 0,
            ib_bars: DEFAULT_IB_BARS,
            session: IbSession::NewYork,
            window: StatsWindow::SixMonths,
            break_rule: BreakRule::ByClose,
            weekdays: [true; 5],
            ticker_menu_open: false,
            duration_menu_open: false,
            loading: false,
            error: None,
            loaded_key: None,
            bars: None,
            report: None,
            retest_report: None,
            continuation_report: None,
            levels_report: None,
            report_key: None,
            fetch_gen: 0,
        }
    }
}

impl IbReportState {
    pub fn symbol(&self) -> String {
        let assets = discover_fortress_assets(None);
        assets[self.asset_idx.min(assets.len() - 1)].symbol.clone()
    }

    /// Toggles a single weekday pill (`0 = Mon .. 4 = Fri`) while keeping at
    /// least one weekday active.
    pub fn toggle_weekday(&mut self, idx: usize) {
        if idx >= 5 {
            return;
        }
        let active_count = self.weekdays.iter().filter(|&&on| on).count();
        if self.weekdays[idx] && active_count <= 1 {
            return;
        }
        self.weekdays[idx] = !self.weekdays[idx];
    }

    /// Ensures both cached reports reflect the current `(session, ib_bars, break_rule, weekdays)`
    /// whenever bars are already loaded in memory.
    pub fn recompute_if_loaded(&mut self) {
        let clamped_bars = self.ib_bars.clamp(1, 25);
        let Some((loaded_asset, loaded_window)) = self.loaded_key else {
            return;
        };
        if loaded_asset != self.asset_idx || loaded_window != self.window {
            return;
        }
        let target_key = (
            loaded_asset,
            loaded_window,
            self.session,
            clamped_bars,
            self.break_rule,
            self.weekdays,
        );
        if self.report_key == Some(target_key)
            && self.report.is_some()
            && self.retest_report.is_some()
            && self.continuation_report.is_some()
            && self.levels_report.is_some()
        {
            return;
        }
        if let Some(bars) = self.bars.as_deref() {
            self.report = Some(compute_ib_formation_report_for_weekdays(
                bars,
                self.session,
                clamped_bars,
                self.break_rule,
                &self.weekdays,
            ));
            self.retest_report = Some(compute_ib_retest_extension_report_for_weekdays(
                bars,
                self.session,
                clamped_bars,
                self.break_rule,
                &self.weekdays,
            ));
            self.continuation_report = Some(compute_ib_continuation_report_for_weekdays(
                bars,
                self.session,
                clamped_bars,
                &self.weekdays,
            ));
            self.levels_report = Some(compute_ib_levels_report_for_weekdays(
                bars,
                self.session,
                clamped_bars,
                &self.weekdays,
            ));
            self.report_key = Some(target_key);
        }
    }

    /// Stores newly fetched bars and immediately computes all reports.
    pub fn apply_loaded_bars(
        &mut self,
        asset_idx: usize,
        window: StatsWindow,
        result: Result<Vec<OhlcvBar>, String>,
    ) {
        self.loading = false;
        match result {
            Ok(bars) => {
                self.error = None;
                self.loaded_key = Some((asset_idx, window));
                self.bars = Some(Arc::new(bars));
                self.report_key = None;
                self.recompute_if_loaded();
            }
            Err(err) => {
                self.error = Some(err);
                self.bars = None;
                self.loaded_key = None;
                self.report = None;
                self.retest_report = None;
                self.continuation_report = None;
                self.levels_report = None;
                self.report_key = None;
            }
        }
    }
}

/// Shared click callback type for IB Report controls.
pub type ClickCb = Box<dyn Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App)>;

/// Callback bundle passed from `BajangApp` into [`render_ib_report_panel`].
pub struct IbReportHandlers {
    pub on_pick_scenario: Box<dyn Fn(RetestScenario) -> ClickCb>,
    pub on_toggle_ticker: ClickCb,
    pub on_pick_asset: Box<dyn Fn(usize) -> ClickCb>,
    pub on_toggle_duration: ClickCb,
    pub on_pick_duration: Box<dyn Fn(usize) -> ClickCb>,
    pub on_pick_session: Box<dyn Fn(IbSession) -> ClickCb>,
    pub on_pick_window: Box<dyn Fn(StatsWindow) -> ClickCb>,
    pub on_pick_rule: Box<dyn Fn(BreakRule) -> ClickCb>,
    pub on_toggle_weekday: Box<dyn Fn(usize) -> ClickCb>,
    pub on_run_report: ClickCb,
}

/// Renders the IB Report card with a shared header, shared single toolbar,
/// and all 4 report sections stacked vertically for smooth scrolling.
pub fn render_ib_report_panel(
    state: &IbReportState,
    handlers: IbReportHandlers,
) -> gpui::Stateful<Div> {
    let clamped_bars = state.ib_bars.clamp(1, 25);

    let header = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(TEXT)
                        .child("Initial Balance Reports"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Formation order, post-break retests, continuation & extension levels from local Fortress M5 data"),
                ),
        )
        .child(
            div()
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .whitespace_nowrap()
                .child(format!(
                    "{} · {}",
                    format_ib_duration(clamped_bars),
                    state.break_rule.label()
                )),
        );

    let on_pick_scenario = handlers.on_pick_scenario;
    let controls_handlers = ControlsHandlers {
        on_toggle_ticker: handlers.on_toggle_ticker,
        on_pick_asset: handlers.on_pick_asset,
        on_toggle_duration: handlers.on_toggle_duration,
        on_pick_duration: handlers.on_pick_duration,
        on_pick_session: handlers.on_pick_session,
        on_pick_window: handlers.on_pick_window,
        on_pick_rule: handlers.on_pick_rule,
        on_toggle_weekday: handlers.on_toggle_weekday,
        on_run_report: handlers.on_run_report,
    };
    let controls = render_controls_row(state, controls_handlers);

    let mut root = div()
        .id("ib-report-1-root")
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(header)
        .child(controls);

    if let Some(err) = &state.error {
        root = root.child(
            div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(DOWN_BG)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(DOWN_FG)
                .child(format!("Could not load Fortress bars: {err}")),
        );
    }

    if state.loading {
        return root.child(
            div()
                .px_3()
                .py_6()
                .rounded_md()
                .bg(BG)
                .border_1()
                .border_color(BORDER)
                .text_sm()
                .text_color(MUTED)
                .child(format!(
                    "Loading {} M5 bars for {}…",
                    state.symbol(),
                    window_short_label(state.window)
                )),
        );
    }

    let any_loaded = state.report.is_some()
        || state.retest_report.is_some()
        || state.continuation_report.is_some()
        || state.levels_report.is_some();

    if !any_loaded {
        return root.child(
            div()
                .px_3()
                .py_6()
                .rounded_md()
                .bg(BG)
                .border_1()
                .border_color(BORDER)
                .text_sm()
                .text_color(MUTED)
                .child("Click Run Report to compute Initial Balance reports from local Fortress data."),
        );
    }

    let any_sessions = state.report.as_ref().is_some_and(|r| r.overall_total > 0)
        || state
            .retest_report
            .as_ref()
            .is_some_and(|r| r.overall_total > 0)
        || state
            .continuation_report
            .as_ref()
            .is_some_and(|r| r.overall_total > 0)
        || state
            .levels_report
            .as_ref()
            .is_some_and(|r| r.total_sessions > 0);

    if !any_sessions {
        return root.child(
            div()
                .px_3()
                .py_6()
                .rounded_md()
                .bg(BG)
                .border_1()
                .border_color(BORDER)
                .text_sm()
                .text_color(MUTED)
                .child("No completed Initial Balance sessions matched this window and session filter."),
        );
    }

    let mut sections = div().flex().flex_col().gap_5();

    if let Some(latest) = state.report.as_ref().and_then(|r| r.latest) {
        sections = sections.child(render_latest_session_strip(latest));
    }

    // 1. Formation Order → Outcome
    let formation_body = match &state.report {
        Some(stats) if stats.overall_total > 0 => {
            let charts_panel =
                render_charts_panel(clamped_bars, state.session, &state.weekdays, stats);
            let insights_panel = render_insights_panel(stats);
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(charts_panel)
                .child(insights_panel)
        }
        _ => empty_section_notice(
            "No completed Initial Balance sessions matched this window and session filter.",
        ),
    };
    sections = sections.child(render_report_section(
        "ib-section-formation",
        "1. Formation Order → Outcome",
        "When the IB low forms first (Bullish IB) vs high first (Bearish IB), how often does the session break up, down, both, or hold inside?",
        formation_body,
    ));

    // 2. Retest & Extensions
    let retest_body = match &state.retest_report {
        Some(report) if report.overall_total > 0 => render_retest_extension_view(
            state.scenario,
            clamped_bars,
            state.session,
            &state.weekdays,
            report,
            on_pick_scenario,
        ),
        _ => empty_section_notice(
            "No post-break Bullish IB / Bearish IB sessions matched this window and session filter.",
        ),
    };
    sections = sections.child(render_report_section(
        "ib-section-retest",
        "2. Retest & Extensions",
        "Strictly after the first break bar, how often does price pull back to IB levels (IBH / 0.75 / 0.50 / 0.25 / IBL, anchored from IBL) or reach extensions (±0.5R to ±2.0R)?",
        retest_body,
    ));

    // 3. Opening Candle Continuation
    let continuation_body = match &state.continuation_report {
        Some(report) if report.overall_total > 0 => {
            let charts_panel = render_continuation_charts_panel(
                clamped_bars,
                state.session,
                &state.weekdays,
                report,
            );
            let insights_panel = render_continuation_insights_panel(report);
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(charts_panel)
                .child(insights_panel)
        }
        _ => empty_section_notice("No completed sessions matched this window and session filter."),
    };
    sections = sections.child(render_report_section(
        "ib-section-continuation",
        "3. Opening Candle Continuation",
        "When the IB opening candle closes bullish vs bearish, how often does the session close in the same direction (Continued) or reverse?",
        continuation_body,
    ));

    // 4. Extension Levels (-4.0R → +4.0R)
    let levels_body = match &state.levels_report {
        Some(report) if report.total_sessions > 0 => div().child(render_levels_histogram_panel(
            clamped_bars,
            state.session,
            &state.weekdays,
            report,
        )),
        _ => empty_section_notice(
            "No completed Initial Balance sessions matched this window and session filter.",
        ),
    };
    sections = sections.child(render_report_section(
        "ib-section-levels",
        "4. Extension Levels (-4.0R → +4.0R)",
        "Cumulative hit rate across 16 symmetric 0.5R extension levels scanned strictly after the IB closes.",
        levels_body,
    ));

    root.child(sections)
}

fn render_report_section(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    body: Div,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_3()
        .pt_4()
        .border_t_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(TEXT)
                        .child(title),
                )
                .child(div().text_xs().text_color(MUTED).child(subtitle)),
        )
        .child(body)
}

fn empty_section_notice(message: &'static str) -> Div {
    div()
        .px_3()
        .py_4()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .text_xs()
        .text_color(MUTED)
        .child(message)
}

struct ControlsHandlers {
    on_toggle_ticker: ClickCb,
    on_pick_asset: Box<dyn Fn(usize) -> ClickCb>,
    on_toggle_duration: ClickCb,
    on_pick_duration: Box<dyn Fn(usize) -> ClickCb>,
    on_pick_session: Box<dyn Fn(IbSession) -> ClickCb>,
    on_pick_window: Box<dyn Fn(StatsWindow) -> ClickCb>,
    on_pick_rule: Box<dyn Fn(BreakRule) -> ClickCb>,
    on_toggle_weekday: Box<dyn Fn(usize) -> ClickCb>,
    on_run_report: ClickCb,
}

fn render_controls_row(state: &IbReportState, handlers: ControlsHandlers) -> Div {
    let assets = discover_fortress_assets(None);
    let cur_asset = &assets[state.asset_idx.min(assets.len() - 1)];

    let mut ticker_wrap = div().relative().child(
        div()
            .id("ib-report-ticker-trigger")
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(ROW_ALT)
            .border_1()
            .border_color(if state.ticker_menu_open { ACCENT } else { BORDER })
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(TEXT)
            .whitespace_nowrap()
            .child(format!("{} ▾", cur_asset.symbol))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(handlers.on_toggle_ticker),
    );

    if state.ticker_menu_open {
        let mut menu = div()
            .id("ib-report-ticker-menu")
            .occlude()
            .absolute()
            .top_full()
            .left_0()
            .mt_1()
            .w(px(188.0))
            .max_h(px(360.0))
            .overflow_y_scroll()
            .p_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_0p5()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for (idx, asset) in assets.iter().enumerate() {
            let selected = idx == state.asset_idx;
            menu = menu.child(
                div()
                    .id(format!("ib-report-asset-{idx}"))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(if selected { ACCENT } else { CARD })
                    .hover(|s| s.bg(if selected { ACCENT } else { ROW_ALT }))
                    .text_xs()
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(asset.symbol.clone()),
                    )
                    .child(
                        div()
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(asset.label.clone()),
                    )
                    .on_click((handlers.on_pick_asset)(idx)),
            );
        }
        ticker_wrap = ticker_wrap.child(deferred(menu).with_priority(1));
    }

    let mut duration_wrap = div().relative().child(
        div()
            .id("ib-report-duration-trigger")
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(ROW_ALT)
            .border_1()
            .border_color(if state.duration_menu_open {
                ACCENT
            } else {
                BORDER
            })
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(TEXT)
            .whitespace_nowrap()
            .child(format!("{} ▾", format_ib_duration(state.ib_bars)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(handlers.on_toggle_duration),
    );

    if state.duration_menu_open {
        let mut menu = div()
            .id("ib-report-duration-menu")
            .occlude()
            .absolute()
            .top_full()
            .left_0()
            .mt_1()
            .w(px(140.0))
            .p_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_0p5()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for &bars in REPORT_IB_DURATIONS {
            let selected = state.ib_bars == bars;
            menu = menu.child(
                div()
                    .id(format!("ib-report-duration-{bars}"))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(if selected { ACCENT } else { CARD })
                    .hover(|s| s.bg(if selected { ACCENT } else { ROW_ALT }))
                    .text_xs()
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format_ib_duration(bars)),
                    )
                    .on_click((handlers.on_pick_duration)(bars)),
            );
        }
        duration_wrap = duration_wrap.child(deferred(menu).with_priority(1));
    }

    let session_pills = REPORT_SESSIONS.iter().copied().fold(
        div().flex().flex_row().items_center().gap_0p5(),
        |row, session| {
            let selected = state.session == session;
            row.child(
                div()
                    .id(format!("ib-report-session-{}", session.label()))
                    .px_1p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if selected { ACCENT } else { BORDER })
                    .text_color(if selected { ACCENT_DARK } else { MUTED })
                    .child(session.label())
                    .on_click((handlers.on_pick_session)(session)),
            )
        },
    );

    let window_pills = REPORT_WINDOWS.iter().copied().fold(
        div().flex().flex_row().items_center().gap_0p5(),
        |row, window| {
            let selected = state.window == window;
            let label = window_short_label(window);
            row.child(
                div()
                    .id(format!("ib-report-window-{label}"))
                    .px_1p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if selected { ACCENT } else { BORDER })
                    .text_color(if selected { ACCENT_DARK } else { MUTED })
                    .child(label)
                    .on_click((handlers.on_pick_window)(window)),
            )
        },
    );

    let rule_pills = BreakRule::ALL.iter().copied().fold(
        div().flex().flex_row().items_center().gap_0p5(),
        |row, rule| {
            let selected = state.break_rule == rule;
            row.child(
                div()
                    .id(format!("ib-report-rule-{}", rule.label()))
                    .px_1p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if selected { ACCENT } else { BORDER })
                    .text_color(if selected { ACCENT_DARK } else { MUTED })
                    .child(rule.label())
                    .on_click((handlers.on_pick_rule)(rule)),
            )
        },
    );

    let day_pills = REPORT_WEEKDAY_LABELS.iter().copied().enumerate().fold(
        div().flex().flex_row().items_center().gap_0p5(),
        |row, (idx, label)| {
            let selected = state.weekdays[idx];
            row.child(
                div()
                    .id(format!("ib-report-day-{label}"))
                    .px_1p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if selected { ACCENT } else { BORDER })
                    .text_color(if selected { ACCENT_DARK } else { MUTED })
                    .child(label)
                    .on_click((handlers.on_toggle_weekday)(idx)),
            )
        },
    );

    let run_btn = div()
        .id("ib-report-run-btn")
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .whitespace_nowrap()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .bg(ACCENT)
        .text_color(ACCENT_DARK)
        .child(if state.loading { "Running…" } else { "Run Report" })
        .on_click(handlers.on_run_report);

    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .p_2()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(ticker_wrap)
                .child(duration_wrap)
                .child(control_group("Session", session_pills))
                .child(control_group("Window", window_pills))
                .child(control_group("Break Rule", rule_pills))
                .child(control_group("Days", day_pills)),
        )
        .child(run_btn)
}

fn control_group(label: &str, pills: Div) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(MUTED)
                .whitespace_nowrap()
                .child(label.to_string()),
        )
        .child(pills)
}

fn render_latest_session_strip(
    latest: bajang_core::ib_stats::IbLatestSession,
) -> gpui::Stateful<Div> {
    let (form_bg, form_fg) = match latest.formation_order {
        IbFormationOrder::LowFirst => (UP_BG, UP_FG),
        IbFormationOrder::HighFirst => (DOWN_BG, DOWN_FG),
        IbFormationOrder::SameBarTie => (NEUTRAL_BG, NEUTRAL_FG),
    };
    let (out_bg, out_fg) = match latest.outcome {
        IbOutcome::SingleUp => (UP_BG, UP_FG),
        IbOutcome::SingleDown => (DOWN_BG, DOWN_FG),
        IbOutcome::DoubleBreak => (WARN_BG, WARN_FG),
        IbOutcome::NoBreak => (NEUTRAL_BG, NEUTRAL_FG),
    };

    div()
        .id("ib-report-latest-session")
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child("LATEST SESSION"),
                )
                .child(pill_badge(
                    format!(
                        "{} · {}",
                        latest.formation_order.label(),
                        latest.formation_order.short_label()
                    ),
                    form_bg,
                    form_fg,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_4()
                .child(latest_kv("IB Size", format_ib_size(latest.ib_range)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(div().text_xs().text_color(MUTED).child("Outcome"))
                        .child(pill_badge(latest.outcome.label().to_string(), out_bg, out_fg)),
                )
                .child(latest_kv("Session Date", format_date_key(latest.date_key))),
        )
}

fn latest_kv(label: &str, value: String) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(div().text_xs().text_color(MUTED).child(label.to_string()))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child(value),
        )
}

fn pill_badge(label: String, bg: Rgba, fg: Rgba) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
        .child(label)
}

fn render_charts_panel(
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    stats: &FormationOrderOutcomeStats,
) -> gpui::Stateful<Div> {
    let bullish_col = render_stacked_bar_column(
        "Bullish IB",
        "Low First · High Last",
        stats.low_first,
    );
    let bearish_col = render_stacked_bar_column(
        "Bearish IB",
        "High First · Low Last",
        stats.high_first,
    );

    let legend = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap_4()
        .pt_2()
        .child(legend_item("Up Break", UP_FG))
        .child(legend_item("Down Break", DOWN_FG))
        .child(legend_item("Double Break", WARN_FG))
        .child(legend_item("No Break", NEUTRAL_FG));

    let mut panel = div()
        .id("ib-report-charts-panel")
        .flex_1()
        .min_w(px(320.0))
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Charts"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("100% stacked outcome distribution"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_center()
                .gap_8()
                .py_2()
                .child(bullish_col)
                .child(bearish_col),
        )
        .child(legend);

    if stats.same_bar_tie.total > 0 {
        panel = panel.child(
            div()
                .text_xs()
                .text_color(MUTED)
                .text_center()
                .child(format!("Same-bar ties: {}", stats.same_bar_tie.total)),
        );
    }

    if !stats.recent_sessions.is_empty() {
        panel = panel.child(render_last_5_sessions_strip(&stats.recent_sessions));
    }

    panel.child(
        div()
            .id("ib-report-settings-footer")
            .pt_2()
            .border_t_1()
            .border_color(BORDER)
            .text_xs()
            .text_color(MUTED)
            .child(format_settings_footer(
                ib_bars,
                session,
                stats.break_rule,
                weekdays,
                stats,
            )),
    )
}

fn render_last_5_sessions_strip(sessions: &[IbLatestSession]) -> gpui::Stateful<Div> {
    let pills = sessions.iter().copied().fold(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_2(),
        |row, s| {
            let (bg, fg) = match s.outcome {
                IbOutcome::SingleUp => (UP_BG, UP_FG),
                IbOutcome::SingleDown => (DOWN_BG, DOWN_FG),
                IbOutcome::DoubleBreak => (WARN_BG, WARN_FG),
                IbOutcome::NoBreak => (NEUTRAL_BG, NEUTRAL_FG),
            };
            row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(MUTED)
                            .child(format_short_date(s.date_key)),
                    )
                    .child(pill_badge(s.outcome.label().to_string(), bg, fg)),
            )
        },
    );

    div()
        .id("ib-report-last-5-sessions")
        .flex()
        .flex_col()
        .gap_1p5()
        .pt_2()
        .border_t_1()
        .border_color(BORDER)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .text_center()
                .child("Last 5 Sessions"),
        )
        .child(pills)
}

fn render_stacked_bar_column(
    title: &str,
    subtitle: &str,
    bucket: FormationOrderBucket,
) -> Div {
    let mut bar = div()
        .w(px(118.0))
        .h(px(BAR_HEIGHT_PX))
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(BORDER)
        .bg(ROW_ALT)
        .flex()
        .flex_col();

    if bucket.total == 0 {
        bar = bar.items_center().justify_center().child(
            div()
                .text_xs()
                .text_color(MUTED)
                .child("No sessions"),
        );
    } else {
        let segments = build_stacked_segments(bucket);
        let heights = compute_segment_heights(&segments, BAR_HEIGHT_PX);
        for (seg, h) in segments.into_iter().zip(heights) {
            if seg.count == 0 || h <= 0.0 {
                continue;
            }
            let mut seg_div = div()
                .w_full()
                .h(px(h))
                .bg(seg.color)
                .flex()
                .items_center()
                .justify_center();
            if should_show_inline_pct(seg.pct) {
                seg_div = seg_div.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(ACCENT_DARK)
                        .child(format_pct(seg.pct)),
                );
            }
            bar = bar.child(seg_div);
        }
    }

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(bar)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child(format!("{subtitle} · n={}", bucket.total)),
                ),
        )
}

fn legend_item(label: &str, color: Rgba) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(div().w(px(10.0)).h(px(10.0)).rounded_sm().bg(color))
        .child(div().text_xs().text_color(MUTED).child(label.to_string()))
}

fn render_insights_panel(stats: &FormationOrderOutcomeStats) -> gpui::Stateful<Div> {
    let mut table = div()
        .id("ib-report-insights-panel")
        .flex_1()
        .min_w(px(320.0))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Insights"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Conditional break frequency"),
                ),
        )
        .child(insights_header_row())
        .child(render_insights_group(
            "Bullish IB (Low First, High Last)",
            stats.low_first,
            UP_FG,
        ))
        .child(render_insights_group(
            "Bearish IB (High First, Low Last)",
            stats.high_first,
            DOWN_FG,
        ));

    if stats.same_bar_tie.total > 0 {
        table = table.child(render_insights_group(
            "Same-Bar Tie",
            stats.same_bar_tie,
            NEUTRAL_FG,
        ));
    }

    table
}

fn insights_header_row() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(BORDER)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(MUTED)
        .child(div().flex_1().child("Category"))
        .child(div().w(px(80.0)).text_right().child("Frequency"))
        .child(div().w(px(84.0)).text_right().child("Percentage"))
}

fn render_insights_group(title: &str, bucket: FormationOrderBucket, title_fg: Rgba) -> Div {
    let mut group = div()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(
            div()
                .px_2()
                .py_1p5()
                .bg(ROW_ALT)
                .border_b_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(title_fg)
                .child(title.to_string()),
        );

    for (idx, seg) in build_stacked_segments(bucket).into_iter().enumerate() {
        let row_bg = if idx % 2 == 1 { ROW_ALT } else { CARD };
        group = group.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .px_2()
                .py_1p5()
                .bg(row_bg)
                .border_b_1()
                .border_color(BORDER)
                .text_xs()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .text_color(TEXT)
                        .child(div().w(px(8.0)).h(px(8.0)).rounded_sm().bg(seg.color))
                        .child(seg.label),
                )
                .child(
                    div()
                        .w(px(80.0))
                        .text_right()
                        .text_color(TEXT)
                        .child(seg.count.to_string()),
                )
                .child(
                    div()
                        .w(px(84.0))
                        .text_right()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(seg.color)
                        .child(format_pct(seg.pct)),
                ),
        );
    }

    group.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .px_2()
            .py_1p5()
            .bg(ROW_ALT)
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .child(div().flex_1().text_color(TEXT).child("Total"))
            .child(
                div()
                    .w(px(80.0))
                    .text_right()
                    .text_color(TEXT)
                    .child(bucket.total.to_string()),
            )
            .child(
                div()
                    .w(px(84.0))
                    .text_right()
                    .text_color(MUTED)
                    .child(if bucket.total > 0 { "100.0%" } else { "0.0%" }),
            ),
    )
}

fn render_retest_extension_view(
    selected_scenario: RetestScenario,
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    report: &IbRetestExtensionReport,
    on_pick_scenario: Box<dyn Fn(RetestScenario) -> ClickCb>,
) -> Div {
    let scenario_pills = RetestScenario::ALL.iter().copied().fold(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5(),
        |row, scenario| {
            let selected = scenario == selected_scenario;
            let n = report
                .bucket(scenario.formation_order(), scenario.break_side())
                .total;
            row.child(
                div()
                    .id(format!("ib-retest-scenario-{}", scenario.label()))
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if selected { ACCENT } else { BORDER })
                    .text_color(if selected { ACCENT_DARK } else { MUTED })
                    .child(format!("{} (n={n})", scenario.label()))
                    .on_click((on_pick_scenario)(scenario)),
            )
        },
    );

    let bucket = report.bucket(
        selected_scenario.formation_order(),
        selected_scenario.break_side(),
    );
    let retest_bars = build_retest_bars(bucket, selected_scenario.break_side());
    let ext_bars = build_extension_bars(bucket, selected_scenario.break_side());

    let left_panel = render_horizontal_bar_panel(
        "ib-retest-left-panel",
        "Post-Break Retest",
        "Cumulative hit rate after break bar",
        &retest_bars,
        bucket.total,
        Some(match selected_scenario.break_side() {
            BreakSide::Up => "IBH",
            BreakSide::Down => "IBL",
        }),
        true,
    );
    let right_panel = render_horizontal_bar_panel(
        "ib-retest-right-panel",
        "Extension Hit Rate",
        "Cumulative hit rate after break bar",
        &ext_bars,
        bucket.total,
        None,
        false,
    );

    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(BG)
                .border_1()
                .border_color(BORDER)
                .child(scenario_pills)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(selected_scenario.accent_color())
                        .child(format!("n={} sessions", bucket.total)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_3()
                .child(left_panel)
                .child(right_panel),
        )
        .child(
            div()
                .id("ib-retest-settings-footer")
                .px_3()
                .py_2()
                .rounded_md()
                .bg(BG)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child(format_retest_settings_footer(
                    ib_bars,
                    session,
                    report.break_rule,
                    weekdays,
                    report,
                    selected_scenario,
                )),
        )
}

fn render_horizontal_bar_panel(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    bars: &[HorizontalBarSpec],
    total: usize,
    highlight_label: Option<&'static str>,
    separate_first_row: bool,
) -> gpui::Stateful<Div> {
    let mut panel = div()
        .id(id)
        .flex_1()
        .min_w(px(320.0))
        .flex()
        .flex_col()
        .gap_2p5()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(title),
                )
                .child(div().text_xs().text_color(MUTED).child(subtitle)),
        );

    if total == 0 {
        return panel.child(
            div()
                .px_3()
                .py_4()
                .rounded_md()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child("No sessions in this scenario bucket."),
        );
    }

    for (idx, spec) in bars.iter().enumerate() {
        let is_highlighted = highlight_label == Some(spec.label);
        let is_summary = separate_first_row && idx == 0;
        let clamped_pct = if spec.pct.is_finite() {
            spec.pct.clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let fill_w = px(220.0 * (clamped_pct / 100.0));
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .font_weight(if is_highlighted {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_highlighted {
                                    spec.color
                                } else if is_summary {
                                    MUTED
                                } else {
                                    TEXT
                                })
                                .child(div().w(px(8.0)).h(px(8.0)).rounded_sm().bg(spec.color))
                                .child(spec.label),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(spec.color)
                                .child(format_bar_value(spec.pct, spec.count)),
                        ),
                )
                .child(
                    div()
                        .w(px(220.0))
                        .h(px(10.0))
                        .rounded_sm()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(if spec.count > 0 {
                                    fill_w.max(px(2.0))
                                } else {
                                    px(0.0)
                                })
                                .bg(spec.color),
                        ),
                ),
        );
        if is_summary {
            panel = panel.child(div().w_full().h(px(1.0)).my_0p5().bg(BORDER));
        }
    }

    panel
}

fn render_continuation_charts_panel(
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    report: &IbContinuationReport,
) -> gpui::Stateful<Div> {
    let bullish_col = render_continuation_bar_column(
        "Bullish Open",
        "IB Close > IB Open",
        report.bullish_open,
        true,
    );
    let bearish_col = render_continuation_bar_column(
        "Bearish Open",
        "IB Close < IB Open",
        report.bearish_open,
        false,
    );

    let legend = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap_4()
        .pt_2()
        .child(legend_item("Continued (Bull)", UP_FG))
        .child(legend_item("Continued (Bear)", DOWN_FG))
        .child(legend_item("Reversed", MUTED))
        .child(legend_item("Flat", NEUTRAL_FG));

    let mut panel = div()
        .id("ib-continuation-charts-panel")
        .flex_1()
        .min_w(px(320.0))
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Charts"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("100% stacked continuation distribution"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_center()
                .gap_8()
                .py_2()
                .child(bullish_col)
                .child(bearish_col),
        )
        .child(legend);

    if report.flat_open.total > 0 {
        panel = panel.child(
            div()
                .text_xs()
                .text_color(MUTED)
                .text_center()
                .child(format!("Flat opens: {}", report.flat_open.total)),
        );
    }

    panel.child(
        div()
            .id("ib-continuation-settings-footer")
            .pt_2()
            .border_t_1()
            .border_color(BORDER)
            .text_xs()
            .text_color(MUTED)
            .child(format_continuation_settings_footer(
                ib_bars, session, weekdays, report,
            )),
    )
}

fn render_continuation_bar_column(
    title: &str,
    subtitle: &str,
    bucket: ContinuationBucket,
    is_bullish: bool,
) -> Div {
    let mut bar = div()
        .w(px(118.0))
        .h(px(BAR_HEIGHT_PX))
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(BORDER)
        .bg(ROW_ALT)
        .flex()
        .flex_col();

    if bucket.total == 0 {
        bar = bar.items_center().justify_center().child(
            div()
                .text_xs()
                .text_color(MUTED)
                .child("No sessions"),
        );
    } else {
        let segments = build_continuation_segments(bucket, is_bullish);
        let heights = compute_segment_heights(&segments, BAR_HEIGHT_PX);
        for (seg, h) in segments.into_iter().zip(heights) {
            if seg.count == 0 || h <= 0.0 {
                continue;
            }
            let mut seg_div = div()
                .w_full()
                .h(px(h))
                .bg(seg.color)
                .flex()
                .items_center()
                .justify_center();
            if should_show_inline_pct(seg.pct) {
                seg_div = seg_div.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(ACCENT_DARK)
                        .child(format_pct(seg.pct)),
                );
            }
            bar = bar.child(seg_div);
        }
    }

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(bar)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child(format!("{subtitle} · n={}", bucket.total)),
                ),
        )
}

fn render_continuation_insights_panel(report: &IbContinuationReport) -> gpui::Stateful<Div> {
    let mut table = div()
        .id("ib-continuation-insights-panel")
        .flex_1()
        .min_w(px(320.0))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Insights"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Conditional session close frequency"),
                ),
        )
        .child(insights_header_row())
        .child(render_continuation_insights_group(
            "Bullish Open (IB Close > IB Open)",
            report.bullish_open,
            true,
            UP_FG,
        ))
        .child(render_continuation_insights_group(
            "Bearish Open (IB Close < IB Open)",
            report.bearish_open,
            false,
            DOWN_FG,
        ));

    if report.flat_open.total > 0 {
        table = table.child(render_continuation_insights_group(
            "Flat Open (IB Close == IB Open)",
            report.flat_open,
            true,
            NEUTRAL_FG,
        ));
    }

    table
}

fn render_continuation_insights_group(
    title: &str,
    bucket: ContinuationBucket,
    is_bullish: bool,
    title_fg: Rgba,
) -> Div {
    let mut group = div()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(
            div()
                .px_2()
                .py_1p5()
                .bg(ROW_ALT)
                .border_b_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(title_fg)
                .child(title.to_string()),
        );

    let segments = build_continuation_segments(bucket, is_bullish);
    for (idx, seg) in segments.into_iter().take(3).enumerate() {
        let row_bg = if idx % 2 == 1 { ROW_ALT } else { CARD };
        group = group.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .px_2()
                .py_1p5()
                .bg(row_bg)
                .border_b_1()
                .border_color(BORDER)
                .text_xs()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .text_color(TEXT)
                        .child(div().w(px(8.0)).h(px(8.0)).rounded_sm().bg(seg.color))
                        .child(seg.label),
                )
                .child(
                    div()
                        .w(px(80.0))
                        .text_right()
                        .text_color(TEXT)
                        .child(seg.count.to_string()),
                )
                .child(
                    div()
                        .w(px(84.0))
                        .text_right()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(seg.color)
                        .child(format_pct(seg.pct)),
                ),
        );
    }

    group.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .px_2()
            .py_1p5()
            .bg(ROW_ALT)
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .child(div().flex_1().text_color(TEXT).child("Total"))
            .child(
                div()
                    .w(px(80.0))
                    .text_right()
                    .text_color(TEXT)
                    .child(bucket.total.to_string()),
            )
            .child(
                div()
                    .w(px(84.0))
                    .text_right()
                    .text_color(MUTED)
                    .child(if bucket.total > 0 { "100.0%" } else { "0.0%" }),
            ),
    )
}

fn render_levels_histogram_panel(
    ib_bars: usize,
    session: IbSession,
    weekdays: &[bool; 5],
    report: &IbLevelsReport,
) -> gpui::Stateful<Div> {
    let mut bars_row = div()
        .flex()
        .flex_row()
        .items_end()
        .justify_between()
        .gap_1p5()
        .w_full()
        .pt_4()
        .pb_2();

    for (idx, hit) in report.levels.iter().enumerate() {
        if idx == 8 {
            bars_row = bars_row.child(
                div()
                    .w(px(1.0))
                    .h(px(HISTOGRAM_HEIGHT_PX + 28.0))
                    .mx_1()
                    .bg(BORDER),
            );
        }
        let color = if hit.multiple < 0.0 { MAROON } else { UP_FG };
        let pct_clamped = if hit.pct.is_finite() {
            hit.pct.clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let bar_h = if hit.count > 0 {
            (HISTOGRAM_HEIGHT_PX * (pct_clamped / 100.0)).max(2.0)
        } else {
            0.0
        };

        bars_row = bars_row.child(
            div()
                .flex_1()
                .min_w(px(30.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if hit.count > 0 { color } else { MUTED })
                        .whitespace_nowrap()
                        .child(format_pct(hit.pct)),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(HISTOGRAM_HEIGHT_PX))
                        .rounded_sm()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER)
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .child(div().w_full().h(px(bar_h)).bg(color)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .whitespace_nowrap()
                        .child(format_level_label(hit.multiple)),
                ),
        );
    }

    div()
        .id("ib-levels-histogram-panel")
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Extension Hit Rate Histogram (-4.0R to +4.0R)"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_4()
                        .child(legend_item("Downside (-4.0R..-0.5R)", MAROON))
                        .child(legend_item("Upside (+0.5R..+4.0R)", UP_FG)),
                ),
        )
        .child(bars_row)
        .child(
            div()
                .id("ib-levels-settings-footer")
                .pt_2()
                .border_t_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child(format_levels_settings_footer(
                    ib_bars, session, weekdays, report,
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bucket() -> FormationOrderBucket {
        FormationOrderBucket {
            total: 100,
            single_up: 42,
            single_down: 28,
            double_break: 21,
            no_break: 9,
        }
    }

    #[test]
    fn stacked_segments_preserve_order_and_colors() {
        let segs = build_stacked_segments(sample_bucket());
        assert_eq!(segs[0].label, "Up Break");
        assert_eq!(segs[0].color, UP_FG);
        assert_eq!(segs[0].count, 42);
        assert_eq!(segs[1].label, "Down Break");
        assert_eq!(segs[1].color, DOWN_FG);
        assert_eq!(segs[1].count, 28);
        assert_eq!(segs[2].label, "Double Break");
        assert_eq!(segs[2].color, WARN_FG);
        assert_eq!(segs[2].count, 21);
        assert_eq!(segs[3].label, "No Break");
        assert_eq!(segs[3].color, NEUTRAL_FG);
        assert_eq!(segs[3].count, 9);
    }

    #[test]
    fn inline_pct_threshold_hides_small_segments() {
        assert!(!should_show_inline_pct(0.0));
        assert!(!should_show_inline_pct(9.99));
        assert!(should_show_inline_pct(10.0));
        assert!(should_show_inline_pct(42.5));
        assert!(!should_show_inline_pct(f64::NAN));
    }

    #[test]
    fn formatting_helpers_handle_normal_and_empty_inputs() {
        assert_eq!(format_pct(42.34), "42.3%");
        assert_eq!(format_pct(f64::NAN), "0.0%");
        assert_eq!(format_ib_size(0.0), "—");
        assert_eq!(format_ib_size(0.00234), "0.00234");
        assert_eq!(format_ib_size(1.2345), "1.2345");
        assert_eq!(format_ib_size(24.567), "24.57");
        assert_eq!(window_short_label(StatsWindow::SixMonths), "6m");
        assert_eq!(window_short_label(StatsWindow::OneYear), "1y");
        assert_eq!(window_short_label(StatsWindow::ThreeYears), "3y");
        assert_eq!(window_short_label(StatsWindow::All), "All");

        let stats = FormationOrderOutcomeStats {
            low_first: sample_bucket(),
            overall_total: 100,
            break_rule: BreakRule::ByClose,
            first_date_key: Some(20089),
            last_date_key: Some(20454),
            ..Default::default()
        };
        let footer_all = format_settings_footer(
            12,
            IbSession::NewYork,
            BreakRule::ByClose,
            &[true; 5],
            &stats,
        );
        assert!(footer_all.contains("IB12 · 60m"));
        assert!(footer_all.contains("New York"));
        assert!(footer_all.contains("By Close"));
        assert!(footer_all.contains("Days: All (Mon–Fri)"));
        assert!(footer_all.contains("100 sessions"));

        let footer_subset = format_settings_footer(
            12,
            IbSession::NewYork,
            BreakRule::ByClose,
            &[true, false, false, true, false],
            &stats,
        );
        assert!(footer_subset.contains("Days: Mon, Thu"));
    }

    #[test]
    fn default_state_uses_6m_window_and_all_weekdays() {
        let mut state = IbReportState::default();
        assert_eq!(state.window, StatsWindow::SixMonths);
        assert_eq!(state.weekdays, [true; 5]);
        assert_eq!(format_active_days(&state.weekdays), "All (Mon–Fri)");

        // Can toggle individual days off, keeping at least one active.
        state.toggle_weekday(1); // Tue off
        state.toggle_weekday(2); // Wed off
        state.toggle_weekday(4); // Fri off
        assert_eq!(format_active_days(&state.weekdays), "Mon, Thu");

        state.toggle_weekday(3); // Thu off -> only Mon left
        assert_eq!(format_active_days(&state.weekdays), "Mon");

        // Trying to uncheck the last active day keeps it enabled.
        state.toggle_weekday(0);
        assert_eq!(state.weekdays, [true, false, false, false, false]);
    }

    #[test]
    fn recompute_filters_by_selected_weekday_with_safe_empty_buckets() {
        let day_ts = |y: i64, m: i64, d: i64, h: i64, mi: i64| -> i64 {
            let y = if m <= 2 { y - 1 } else { y };
            let era = (if y >= 0 { y } else { y - 399 }) / 400;
            let yoe = y - era * 400;
            let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            (era * 146097 + doe - 719468) * 86_400 + h * 3600 + mi * 60
        };
        let bar = |t: i64, h: f64, l: f64, c: f64| OhlcvBar {
            timestamp: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 0.0,
        };
        let bars = vec![
            // 2026-01-05 Mon: LowFirst, SingleUp
            bar(day_ts(2026, 1, 5, 14, 30), 10.5, 9.0, 10.0),
            bar(day_ts(2026, 1, 5, 14, 35), 11.0, 9.5, 10.5),
            bar(day_ts(2026, 1, 5, 14, 40), 12.0, 9.5, 11.5),
            // 2026-01-06 Tue: HighFirst, SingleDown
            bar(day_ts(2026, 1, 6, 14, 30), 11.5, 9.5, 10.0),
            bar(day_ts(2026, 1, 6, 14, 35), 10.5, 8.5, 9.0),
            bar(day_ts(2026, 1, 6, 14, 40), 10.0, 7.5, 8.0),
        ];

        let mut state = IbReportState {
            ib_bars: 2,
            ..Default::default()
        };
        state.apply_loaded_bars(0, StatsWindow::SixMonths, Ok(bars));
        assert_eq!(state.report.as_ref().map(|r| r.overall_total), Some(2));
        assert_eq!(
            state.retest_report.as_ref().map(|r| r.overall_total),
            Some(2)
        );

        // Monday only: excludes Tuesday.
        state.weekdays = [true, false, false, false, false];
        state.recompute_if_loaded();
        let mon = state.report.as_ref().expect("report should exist");
        assert_eq!(mon.overall_total, 1);
        assert_eq!(mon.low_first.single_up, 1);
        assert_eq!(mon.low_first.single_up_pct(), 100.0);
        assert_eq!(mon.high_first.total, 0);
        assert_eq!(mon.high_first.single_down_pct(), 0.0);
        assert!(!mon.high_first.single_down_pct().is_nan());

        let mon_retest = state
            .retest_report
            .as_ref()
            .expect("retest report should exist");
        assert_eq!(mon_retest.overall_total, 1);
        assert_eq!(mon_retest.bullish_up.total, 1);
        assert_eq!(mon_retest.bearish_down.total, 0);
    }

    #[test]
    fn scenario_duration_and_bar_formatting() {
        let state = IbReportState::default();
        assert_eq!(state.scenario, RetestScenario::BullishUp);
        assert_eq!(state.ib_bars, DEFAULT_IB_BARS);
        assert_eq!(format_ib_duration(3), "IB3 · 15m");
        assert_eq!(format_ib_duration(6), "IB6 · 30m");
        assert_eq!(format_ib_duration(state.ib_bars), "IB12 · 60m");
        assert_eq!(format_ib_duration(18), "IB18 · 90m");
        assert_eq!(format_ib_duration(24), "IB24 · 120m");
        assert_eq!(REPORT_IB_DURATIONS, &[3, 6, 12, 18, 24]);
        assert_eq!(RetestScenario::BullishUp.label(), "Bullish IB → Up Break");
        assert_eq!(
            RetestScenario::BearishDown.label(),
            "Bearish IB → Down Break"
        );
        assert_eq!(RetestScenario::BearishUp.label(), "Bearish IB → Up Break");
        assert_eq!(
            RetestScenario::BullishDown.label(),
            "Bullish IB → Down Break"
        );

        let bucket = RetestExtensionBucket {
            total: 10,
            no_retest: 2,
            retest_100: 8,
            retest_75: 6,
            retest_50: 4,
            retest_25: 1,
            retest_opposite: 1,
            ext_05: 7,
            ext_10: 5,
            ext_15: 3,
            ext_20: 1,
        };
        let expected_labels = ["No Retest", "IBH", "0.75", "0.50", "0.25", "IBL"];
        for scenario in RetestScenario::ALL {
            let rows = build_retest_bars(bucket, scenario.break_side());
            assert_eq!(rows.map(|b| b.label), expected_labels);
        }

        let retest_up = build_retest_bars(bucket, BreakSide::Up);
        assert_eq!(retest_up[0].color, MUTED);
        assert_eq!(retest_up[1].color, UP_FG);
        assert_eq!(retest_up[1].count, 8);
        assert_eq!(retest_up[2].count, 6);
        assert_eq!(retest_up[3].count, 4);
        assert_eq!(retest_up[4].count, 1);
        assert_eq!(retest_up[5].count, 1);
        assert_eq!(retest_up[5].color, MUTED);
        assert_eq!(
            format_bar_value(retest_up[0].pct, retest_up[0].count),
            "20.0% (2)"
        );

        let exts_up = build_extension_bars(bucket, BreakSide::Up);
        assert_eq!(
            exts_up.map(|b| b.label),
            ["+0.5R", "+1.0R", "+1.5R", "+2.0R"]
        );
        assert!(exts_up.iter().all(|b| b.color == UP_FG));
        assert_eq!(
            format_bar_value(exts_up[1].pct, exts_up[1].count),
            "50.0% (5)"
        );

        let retest_down = build_retest_bars(bucket, BreakSide::Down);
        assert_eq!(retest_down[0].color, MUTED);
        assert_eq!(retest_down[1].color, MUTED);
        assert_eq!(retest_down[1].count, 1);
        assert_eq!(retest_down[2].count, 1);
        assert_eq!(retest_down[3].count, 4);
        assert_eq!(retest_down[4].count, 6);
        assert_eq!(retest_down[5].count, 8);
        assert_eq!(retest_down[5].color, MAROON);

        let exts_down = build_extension_bars(bucket, BreakSide::Down);
        assert_eq!(
            exts_down.map(|b| b.label),
            ["-0.5R", "-1.0R", "-1.5R", "-2.0R"]
        );
        assert!(exts_down.iter().all(|b| b.color == MAROON));

        let report = IbRetestExtensionReport {
            bullish_up: bucket,
            overall_total: 10,
            break_rule: BreakRule::ByClose,
            first_date_key: Some(20089),
            last_date_key: Some(20454),
            ..Default::default()
        };
        let footer = format_retest_settings_footer(
            12,
            IbSession::NewYork,
            BreakRule::ByClose,
            &[true; 5],
            &report,
            RetestScenario::BullishUp,
        );
        assert!(footer.contains("IB12 · 60m"));
        assert!(footer.contains("New York"));
        assert!(footer.contains("By Close"));
        assert!(footer.contains("10 scenario sessions"));
    }

    #[test]
    fn segment_heights_sum_to_exact_bar_height_with_tiny_segments() {
        let empty = build_stacked_segments(FormationOrderBucket::default());
        assert_eq!(compute_segment_heights(&empty, BAR_HEIGHT_PX), [0.0; 4]);

        // 1 session each in three buckets out of 10,000 (~0.01% each -> < 0.03px proportional).
        let skewed = FormationOrderBucket {
            total: 10_000,
            single_up: 9_997,
            single_down: 1,
            double_break: 1,
            no_break: 1,
        };
        let segs = build_stacked_segments(skewed);
        let heights = compute_segment_heights(&segs, BAR_HEIGHT_PX);
        let sum: f32 = heights.iter().sum();
        assert!(
            (sum - BAR_HEIGHT_PX).abs() < 1e-4,
            "expected sum {BAR_HEIGHT_PX}, got {sum} ({heights:?})"
        );
        assert!(heights[1] >= MIN_SEG_HEIGHT_PX);
        assert!(heights[2] >= MIN_SEG_HEIGHT_PX);
        assert!(heights[3] >= MIN_SEG_HEIGHT_PX);
        assert_eq!(heights[0], BAR_HEIGHT_PX - (heights[1] + heights[2] + heights[3]));
    }

    #[test]
    fn level_labels_continuation_segments_and_short_dates() {
        assert_eq!(format_level_label(-4.0), "-4.0");
        assert_eq!(format_level_label(-0.5), "-0.5");
        assert_eq!(format_level_label(0.5), "+0.5");
        assert_eq!(format_level_label(4.0), "+4.0");

        // 2026-01-05 -> 01-05
        assert_eq!(format_short_date(20458), "01-05");

        let cont = ContinuationBucket {
            total: 10,
            continued: 6,
            reversed: 3,
            flat: 1,
        };
        let bull_segs = build_continuation_segments(cont, true);
        assert_eq!(bull_segs[0].label, "Continued");
        assert_eq!(bull_segs[0].color, UP_FG);
        assert_eq!(bull_segs[1].label, "Reversed");
        assert_eq!(bull_segs[1].color, MUTED);
        assert_eq!(bull_segs[2].label, "Flat");
        assert_eq!(bull_segs[2].color, NEUTRAL_FG);
        let heights = compute_segment_heights(&bull_segs, BAR_HEIGHT_PX);
        let sum: f32 = heights.iter().sum();
        assert!((sum - BAR_HEIGHT_PX).abs() < 1e-4);

        let bear_segs = build_continuation_segments(cont, false);
        assert_eq!(bear_segs[0].color, DOWN_FG);

        let cont_report = IbContinuationReport {
            bullish_open: cont,
            overall_total: 10,
            first_date_key: Some(20089),
            last_date_key: Some(20454),
            ..Default::default()
        };
        let cont_footer = format_continuation_settings_footer(
            12,
            IbSession::NewYork,
            &[true; 5],
            &cont_report,
        );
        assert!(cont_footer.contains("IB12 · 60m"));
        assert!(cont_footer.contains("New York"));
        assert!(cont_footer.contains("10 sessions"));

        let levels_report = IbLevelsReport {
            total_sessions: 25,
            first_date_key: Some(20089),
            last_date_key: Some(20454),
            ..Default::default()
        };
        let levels_footer =
            format_levels_settings_footer(12, IbSession::NewYork, &[true; 5], &levels_report);
        assert!(levels_footer.contains("25 sessions"));
        assert!(levels_footer.contains("Cumulative hit rate after IB close"));
    }

    #[test]
    fn down_break_retest_levels_are_anchored_from_ibl() {
        let day_ts = |y: i64, m: i64, d: i64, h: i64, mi: i64| -> i64 {
            let y = if m <= 2 { y - 1 } else { y };
            let era = (if y >= 0 { y } else { y - 399 }) / 400;
            let yoe = y - era * 400;
            let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            (era * 146097 + doe - 719468) * 86_400 + h * 3600 + mi * 60
        };
        let bar = |t: i64, h: f64, l: f64, c: f64| OhlcvBar {
            timestamp: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 0.0,
        };
        // IBH = 110, IBL = 100, R = 10:
        //   0.25 = IBL + 0.25*R = 102.5
        //   0.50 = IBL + 0.50*R = 105.0
        //   0.75 = IBL + 0.75*R = 107.5
        // Post-break pullback reaches 103.0: touches IBL (100) and 0.25 (102.5),
        // does NOT touch 0.50 (105.0) or 0.75 (107.5).
        let bars = vec![
            bar(day_ts(2026, 1, 6, 14, 30), 110.0, 105.0, 108.0),
            bar(day_ts(2026, 1, 6, 14, 35), 106.0, 100.0, 102.0),
            // Break bar closes below IBL (100)
            bar(day_ts(2026, 1, 6, 14, 40), 101.0, 94.0, 98.0),
            // Pullback bar reaches 103.0 (above 0.25 = 102.5, below 0.50 = 105.0)
            bar(day_ts(2026, 1, 6, 14, 45), 103.0, 98.0, 100.0),
        ];
        let report = compute_ib_retest_extension_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        let b = report.bucket(IbFormationOrder::HighFirst, BreakSide::Down);
        assert_eq!(b.total, 1);
        let retest = build_retest_bars(b, BreakSide::Down);
        assert_eq!(
            retest.map(|r| r.label),
            ["No Retest", "IBH", "0.75", "0.50", "0.25", "IBL"]
        );
        assert_eq!(retest[1].count, 0); // IBH opposite edge not touched
        assert_eq!(retest[2].count, 0); // 0.75 (107.5) not touched
        assert_eq!(retest[3].count, 0); // 0.50 (105.0) not touched
        assert_eq!(retest[4].count, 1); // 0.25 (102.5) touched
        assert_eq!(retest[5].count, 1); // IBL (100.0) broken edge touched
    }

    #[test]
    fn fixed_spatial_rows_populate_exact_opposite_edge_wick_touches() {
        let day_ts = |y: i64, m: i64, d: i64, h: i64, mi: i64| -> i64 {
            let y = if m <= 2 { y - 1 } else { y };
            let era = (if y >= 0 { y } else { y - 399 }) / 400;
            let yoe = y - era * 400;
            let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            (era * 146097 + doe - 719468) * 86_400 + h * 3600 + mi * 60
        };
        let bar = |t: i64, h: f64, l: f64, c: f64| OhlcvBar {
            timestamp: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 0.0,
        };
        // Mon (Up Break, LowFirst): IB = [100, 110], breaks up (close=112),
        // then wicks down to 99.5 (below IBL=100) while closing at 104 (NOT a ByClose double break).
        // Tue (Down Break, HighFirst): IB = [100, 110], breaks down (close=98),
        // then wicks up to 110.5 (above IBH=110) while closing at 106 (NOT a ByClose double break).
        let bars = vec![
            bar(day_ts(2026, 1, 5, 14, 30), 106.0, 100.0, 104.0),
            bar(day_ts(2026, 1, 5, 14, 35), 110.0, 104.0, 108.0),
            bar(day_ts(2026, 1, 5, 14, 40), 113.0, 109.0, 112.0),
            bar(day_ts(2026, 1, 5, 14, 45), 108.0, 99.5, 104.0),
            bar(day_ts(2026, 1, 6, 14, 30), 110.0, 104.0, 106.0),
            bar(day_ts(2026, 1, 6, 14, 35), 106.0, 100.0, 102.0),
            bar(day_ts(2026, 1, 6, 14, 40), 101.0, 97.0, 98.0),
            bar(day_ts(2026, 1, 6, 14, 45), 110.5, 101.0, 106.0),
        ];
        let report = compute_ib_retest_extension_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );

        let expected = ["No Retest", "IBH", "0.75", "0.50", "0.25", "IBL"];
        let up = build_retest_bars(
            report.bucket(IbFormationOrder::LowFirst, BreakSide::Up),
            BreakSide::Up,
        );
        assert_eq!(up.map(|r| r.label), expected);
        assert_eq!(up.map(|r| r.count), [0, 1, 1, 1, 1, 1]);
        assert_eq!(up[1].color, UP_FG);
        assert_eq!(up[5].color, MUTED);

        let down = build_retest_bars(
            report.bucket(IbFormationOrder::HighFirst, BreakSide::Down),
            BreakSide::Down,
        );
        assert_eq!(down.map(|r| r.label), expected);
        assert_eq!(down.map(|r| r.count), [0, 1, 1, 1, 1, 1]);
        assert_eq!(down[1].color, MUTED);
        assert_eq!(down[5].color, MAROON);
    }
}
