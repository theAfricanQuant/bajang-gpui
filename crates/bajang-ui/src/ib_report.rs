//! Initial Balance Report #1 — Formation Order → Outcome.
//!
//! Renders an Edgeful-inspired 2-column `Charts` + `Insights` report inside the
//! `Initial Balance` workspace using strictly Bàjāng `theme.rs` palette tokens.

use std::sync::Arc;

use bajang_core::ib_stats::{
    compute_ib_formation_report_for_weekdays, format_date_key, BreakRule, FormationOrderBucket,
    FormationOrderOutcomeStats, IbFormationOrder, IbOutcome, IbSession,
};
use bajang_core::indicators::OhlcvBar;
use bajang_data::fortress::{StatsWindow, FORTRESS_ASSETS};
use gpui::{deferred, div, prelude::*, px, ClickEvent, Div, FontWeight, MouseButton, Rgba};

use crate::theme::{
    ACCENT, ACCENT_DARK, BG, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG, NEUTRAL_FG,
    ROW_ALT, TEXT, UP_BG, UP_FG, WARN_BG, WARN_FG,
};

/// Minimum segment height percentage required to display an inline `%` label.
pub const INLINE_PCT_THRESHOLD: f64 = 10.0;

/// Fixed vertical bar height in pixels for the 100%-stacked formation-order chart.
const BAR_HEIGHT_PX: f32 = 240.0;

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
    let ib_mins = ib_bars.clamp(1, 25) * 5;
    let range = format_date_range(stats.first_date_key, stats.last_date_key);
    let days = format_active_days(weekdays);
    format!(
        "IB {ib_mins}m ({ib_bars} bars) · {} · {} · Days: {days} · {range} · {} sessions",
        session.label(),
        break_rule.label(),
        stats.overall_total
    )
}

/// Self-contained UI state for Initial Balance Report #1.
///
/// Loaded bars are held behind `Arc` so flipping `By Close | By Wick`,
/// `Session`, or weekday pills recomputes without cloning bar vectors on render.
pub struct IbReportState {
    pub asset_idx: usize,
    pub session: IbSession,
    pub window: StatsWindow,
    pub break_rule: BreakRule,
    /// Active trading weekdays `[Mon, Tue, Wed, Thu, Fri]`. Defaults to all ON.
    pub weekdays: [bool; 5],
    pub ticker_menu_open: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Last loaded `(asset_idx, window)` pair for the currently stored `bars`.
    pub loaded_key: Option<(usize, StatsWindow)>,
    pub bars: Option<Arc<Vec<OhlcvBar>>>,
    /// Cached report matching `(loaded_key, session, ib_bars, break_rule, weekdays)`.
    pub report: Option<FormationOrderOutcomeStats>,
    pub report_key: Option<(usize, StatsWindow, IbSession, usize, BreakRule, [bool; 5])>,
    pub fetch_gen: u64,
}

impl Default for IbReportState {
    fn default() -> Self {
        Self {
            asset_idx: 0,
            session: IbSession::NewYork,
            window: StatsWindow::SixMonths,
            break_rule: BreakRule::ByClose,
            weekdays: [true; 5],
            ticker_menu_open: false,
            loading: false,
            error: None,
            loaded_key: None,
            bars: None,
            report: None,
            report_key: None,
            fetch_gen: 0,
        }
    }
}

impl IbReportState {
    pub fn symbol(&self) -> &'static str {
        FORTRESS_ASSETS[self.asset_idx.min(FORTRESS_ASSETS.len() - 1)].symbol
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

    /// Ensures `self.report` reflects the current `(session, ib_bars, break_rule, weekdays)`
    /// whenever bars are already loaded in memory.
    pub fn recompute_if_loaded(&mut self, ib_bars: usize) {
        let clamped_bars = ib_bars.clamp(1, 25);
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
        if self.report_key == Some(target_key) && self.report.is_some() {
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
            self.report_key = Some(target_key);
        }
    }

    /// Stores newly fetched bars and immediately computes the report.
    pub fn apply_loaded_bars(
        &mut self,
        asset_idx: usize,
        window: StatsWindow,
        ib_bars: usize,
        result: Result<Vec<OhlcvBar>, String>,
    ) {
        self.loading = false;
        match result {
            Ok(bars) => {
                self.error = None;
                self.loaded_key = Some((asset_idx, window));
                self.bars = Some(Arc::new(bars));
                self.report_key = None;
                self.recompute_if_loaded(ib_bars);
            }
            Err(err) => {
                self.error = Some(err);
                self.bars = None;
                self.loaded_key = None;
                self.report = None;
                self.report_key = None;
            }
        }
    }
}

/// Shared click callback type for IB Report #1 controls.
pub type ClickCb = Box<dyn Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App)>;

/// Callback bundle passed from `BajangApp` into [`render_ib_report_panel`].
pub struct IbReportHandlers {
    pub on_toggle_ticker: ClickCb,
    pub on_pick_asset: Box<dyn Fn(usize) -> ClickCb>,
    pub on_pick_session: Box<dyn Fn(IbSession) -> ClickCb>,
    pub on_pick_window: Box<dyn Fn(StatsWindow) -> ClickCb>,
    pub on_pick_rule: Box<dyn Fn(BreakRule) -> ClickCb>,
    pub on_toggle_weekday: Box<dyn Fn(usize) -> ClickCb>,
    pub on_run_report: ClickCb,
}

/// Renders the complete IB Report #1 card (`Latest Session` strip + controls +
/// 2-column `Charts` and `Insights` panels).
pub fn render_ib_report_panel(
    state: &IbReportState,
    ib_bars: usize,
    handlers: IbReportHandlers,
) -> gpui::Stateful<Div> {
    let clamped_bars = ib_bars.clamp(1, 25);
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
                        .child("Initial Balance Report #1 · Formation Order → Outcome"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("When the IB low forms first (Bullish IB) vs high first (Bearish IB), how often does the session break up, down, both, or hold inside?"),
                ),
        )
        .child(
            div()
                .px_2()
                .py_0p5()
                .rounded_md()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .child(format!("IB {}m · {}", clamped_bars * 5, state.break_rule.label())),
        );

    let controls = render_controls_row(state, handlers);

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

    let Some(stats) = &state.report else {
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
                .child("Click Run Report to compute Bullish IB / Bearish IB formation-order outcomes from local Fortress data."),
        );
    };

    if stats.overall_total == 0 {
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

    if let Some(latest) = stats.latest {
        root = root.child(render_latest_session_strip(latest));
    }

    let charts_panel = render_charts_panel(clamped_bars, state.session, &state.weekdays, stats);
    let insights_panel = render_insights_panel(stats);

    root.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .gap_3()
            .child(charts_panel)
            .child(insights_panel),
    )
}

fn render_controls_row(state: &IbReportState, handlers: IbReportHandlers) -> Div {
    let cur_asset = &FORTRESS_ASSETS[state.asset_idx.min(FORTRESS_ASSETS.len() - 1)];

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

        for (idx, asset) in FORTRESS_ASSETS.iter().enumerate() {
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
                            .child(asset.symbol),
                    )
                    .child(
                        div()
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(asset.label),
                    )
                    .on_click((handlers.on_pick_asset)(idx)),
            );
        }
        ticker_wrap = ticker_wrap.child(deferred(menu).with_priority(1));
    }

    let session_pills = REPORT_SESSIONS.iter().copied().fold(
        div().flex().flex_row().items_center().gap_1(),
        |row, session| {
            let selected = state.session == session;
            row.child(
                div()
                    .id(format!("ib-report-session-{}", session.label()))
                    .px_2()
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
        div().flex().flex_row().items_center().gap_1(),
        |row, window| {
            let selected = state.window == window;
            let label = window_short_label(window);
            row.child(
                div()
                    .id(format!("ib-report-window-{label}"))
                    .px_2()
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
        div().flex().flex_row().items_center().gap_1(),
        |row, rule| {
            let selected = state.break_rule == rule;
            row.child(
                div()
                    .id(format!("ib-report-rule-{}", rule.label()))
                    .px_2()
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
        div().flex().flex_row().items_center().gap_1(),
        |row, (idx, label)| {
            let selected = state.weekdays[idx];
            row.child(
                div()
                    .id(format!("ib-report-day-{label}"))
                    .px_2()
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
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(ticker_wrap)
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
        .gap_1p5()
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
        assert!(footer_all.contains("IB 60m (12 bars)"));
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

        let mut state = IbReportState::default();
        state.apply_loaded_bars(0, StatsWindow::SixMonths, 2, Ok(bars));
        assert_eq!(state.report.as_ref().map(|r| r.overall_total), Some(2));

        // Monday only: excludes Tuesday.
        state.weekdays = [true, false, false, false, false];
        state.recompute_if_loaded(2);
        let mon = state.report.as_ref().expect("report should exist");
        assert_eq!(mon.overall_total, 1);
        assert_eq!(mon.low_first.single_up, 1);
        assert_eq!(mon.low_first.single_up_pct(), 100.0);
        assert_eq!(mon.high_first.total, 0);
        assert_eq!(mon.high_first.single_down_pct(), 0.0);
        assert!(!mon.high_first.single_down_pct().is_nan());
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
}
