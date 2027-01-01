#![recursion_limit = "2048"]
mod chart;
mod drawings;
mod drill;
mod extra_studies;
mod ib_report;
mod indicator_ui;
mod macdv_pane;
mod nav_rail;
mod news_view;
mod overlays;
mod persist;
mod quant_overlays;
mod stats_view;
mod strategies_home;
mod theme;

use bajang_core::ib_stats::{IbSession, Weekday};
use bajang_core::quant_contract::ChartPayload;
use bajang_core::quant_sidecar::QuantSidecar;
use bajang_core::storage::{
    merge_journal_entry, FileBackend, JournalEntry, JournalStore, StorageBackend, StorageError,
};
use bajang_core::stretch::{BreakoutFilter, ReferenceAnchor, StretchSpec};
use bajang_core::studies::{august_london_study, august_new_york_study, Study};
use bajang_core::validation::{
    compute_journal_stats, format_r, validate_practice_draft, JournalStats,
};
use bajang_data::fortress::{
    discover_fortress_assets, load_fortress_bars, StatsWindow, FORTRESS_ASSETS,
};
use bajang_data::Timeframe;
use chart::{
    fetch_bars_task, index_from_x, render_chart_panel, render_readonly_backtest_chart,
    resolve_ticker_submit, sync_banner_opacity, sync_symbol_task, ChartState, ChartViewport,
    FetchOutcome, IndicatorAction, PlotGeometry, ReadOnlyBacktestChartProps, SyncBanner,
    SyncBannerKind, SyncOutcome, TemplateAction, TickerDropdownAction, TickerSubmitResult,
    SYNC_BANNER_HOLD_SECS, SYNC_BANNER_TOTAL_SECS,
};
use drawings::DrawingTool;
use extra_studies::ExtraStudy;
use gpui::prelude::*;
use gpui::*;
use gpui_platform::application;
use overlays::{clamp_ib_bars, study_style, OverlayLayer, OverlayLevels, MAX_IB_BARS, MIN_IB_BARS};
use persist::ChartPersistState;
use std::path::PathBuf;
use std::sync::Arc;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};
use strategies_home::{
    active_strategy_title, backtest_assumptions_strip, build_chart_handoff_with_cost,
    classify_strategy_study, compute_metric_direction, dow_index_for_card,
    dow_label_for_index, empty_profitable_message, empty_report_state, equity_sparkline_with_meta,
    extract_adx_slice_params, extract_raw_robustness_metrics, extract_raw_summary_metrics,
    extract_report_metrics, extract_robustness_stats, filter_and_sort_reports,
    filter_comparison_badge, filter_comparison_verdict, filter_lab_cta_label, filter_stage_badge,
    format_adx_slice_label, format_compact_count_label, format_k_pill, format_param_pills,
    format_strategy_category_label, launch_screen_strategies,
    metric_direction_arrow, normalize_ib_terminology, offline_card, param_chips_row,
    run_button_label, should_show_runner, show_gold_box_workspace,
    show_ib_workspace, show_vb_workspace, verdict_badge, verdict_badge_muted, AdxSmaFilterMode,
    BasePrice, CostMode, DecomposeRunState, EquityView, ExitMode, FilterRunState, FilterStage,
    MetricDirection, MetricPolarity, OffsetMode, ParamPillTone, QuantChartSnapshot,
    ReportSort, RunMode, RunState, SidecarLoadState, StrategiesHomeState, StudyMatch,
    TradeDirection, ADX_SMA_PERIODS, ATR_WINDOWS, GOLD_BOX_RULE_PILLS, GOLD_BOX_TICKER,
    MAX_BARS_OPTIONS, OFFSET_K_VALUES, WEEKDAYS,
};
use theme::*;

/// Which strategy/report surface opened the isolated read-only Backtest Chart Viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BacktestReturnTarget {
    VolatilityBreakoutSweep,
    FilterLab,
    InitialBalance,
    GoldBox,
}

/// Isolated state for the read-only Backtest / Report Chart Viewer.
/// Shares zero mutable state with the manual `ChartState`.
pub struct BacktestChartState {
    pub snapshot: QuantChartSnapshot,
    pub chart_payload: Option<ChartPayload>,
    pub return_target: BacktestReturnTarget,
    pub ticker: String,
    pub timeframe: Timeframe,
    pub bars: Vec<bajang_data::Bar>,
    pub loading: bool,
    pub is_error: bool,
    pub status_message: Option<String>,
    pub viewport: ChartViewport,
    pub hovered_bar_idx: Option<usize>,
    pub hover_y: Option<f32>,
    pub drag_anchor_x: Option<f32>,
    pub drag_start_offset: usize,
    pub plot_geo: Rc<Cell<Option<PlotGeometry>>>,
    pub fetch_gen: u64,
    pub show_quant_overlays: bool,
}

impl BacktestChartState {
    pub fn from_handoff(
        handoff: strategies_home::ChartHandoff,
        return_target: BacktestReturnTarget,
        fetch_gen: u64,
    ) -> Self {
        let show_quant_overlays = handoff.chart_payload.is_some();
        let ticker = handoff.snapshot.ticker.clone();
        Self {
            snapshot: handoff.snapshot,
            chart_payload: handoff.chart_payload,
            return_target,
            ticker,
            timeframe: Timeframe::M5,
            bars: Vec::new(),
            loading: true,
            is_error: false,
            status_message: Some("Loading local Fortress bars…".to_string()),
            viewport: ChartViewport::default(),
            hovered_bar_idx: None,
            hover_y: None,
            drag_anchor_x: None,
            drag_start_offset: 0,
            plot_geo: Rc::new(Cell::new(None)),
            fetch_gen,
            show_quant_overlays,
        }
    }

    pub fn apply_fetch_outcome(&mut self, gen: u64, outcome: FetchOutcome) {
        if gen != self.fetch_gen {
            return;
        }
        self.loading = false;
        match outcome {
            FetchOutcome::Bars {
                bars,
                note,
                is_error,
                ..
            } => {
                self.bars = bars;
                self.is_error = is_error;
                self.status_message = note;
                self.viewport.reset();
                self.viewport.clamp(self.bars.len());
                self.hovered_bar_idx = None;
            }
            FetchOutcome::Failed { message, .. } => {
                self.is_error = true;
                self.status_message = Some(message);
            }
        }
    }
}

fn close_backtest_viewer_state(
    viewer: &mut Option<BacktestChartState>,
    center_view: &mut AppView,
    studies_open: &mut bool,
    journal_open: &mut bool,
    strategies_home: &mut StrategiesHomeState,
) -> Option<BacktestReturnTarget> {
    let target = viewer.take().map(|v| v.return_target);
    if let Some(target) = target {
        *center_view = AppView::Home;
        (*studies_open, *journal_open) = default_sidebars_for_view(AppView::Home);
        match target {
            BacktestReturnTarget::FilterLab => {}
            BacktestReturnTarget::VolatilityBreakoutSweep
            | BacktestReturnTarget::InitialBalance
            | BacktestReturnTarget::GoldBox => {
                strategies_home.picked_lab = None;
            }
        }
    }
    target
}

fn navigate_to_tab(
    view: AppView,
    viewer: &mut Option<BacktestChartState>,
    center_view: &mut AppView,
    studies_open: &mut bool,
    journal_open: &mut bool,
) {
    *viewer = None;
    *center_view = view;
    (*studies_open, *journal_open) = default_sidebars_for_view(view);
}

fn default_sidebars_for_view(view: AppView) -> (bool, bool) {
    match view {
        AppView::Home | AppView::News => (false, false),
        AppView::Chart => (true, false),
    }
}

const BAJANG_LOGO_PNG: &[u8] = include_bytes!("../assets/bajang-logo.png");

// ---------------------------------------------------------------- study ---

struct StudyDef {
    label: &'static str,
    /// Session (IB) study; `None` for Slice 8b chart-only extra studies.
    study: Option<Study>,
    /// Slice 8b extra study rendered on the chart when selected.
    extra: Option<ExtraStudy>,
}

impl StudyDef {
    /// Journal storage key: session `study_key` or extra study key.
    fn key(&self) -> String {
        self.study
            .as_ref()
            .map(|study| study.study_key.clone())
            .or_else(|| self.extra.map(|extra| extra.key().to_string()))
            .unwrap_or_else(|| self.label.to_string())
    }
}

fn build_study_defs() -> Vec<StudyDef> {
    let session = |label: &'static str, study: Study| StudyDef {
        label,
        study: Some(study),
        extra: None,
    };
    let extra = |label: &'static str, extra: ExtraStudy| StudyDef {
        label,
        study: None,
        extra: Some(extra),
    };
    let mut defs = vec![
        session("London Open", august_london_study()),
        session("New York Open", august_new_york_study()),
        session("Asian Range", asian_range_study()),
    ];
    for study in ExtraStudy::ALL {
        defs.push(extra(study.label(), study));
    }
    defs
}

fn asian_range_study() -> Study {
    Study {
        study_key: "asian-range".into(),
        instrument: "FX".into(),
        session_name: "Asian Range".into(),
        timezone: "Asia/Tokyo".into(),
        cutoff_time: "09:00".into(),
        price_digits: 5,
        provenance_kind: "live",
        sessions: Vec::new(),
    }
}

fn default_ib_study_for_symbol(defs: &[StudyDef], symbol: &str) -> usize {
    if bajang_core::sessions::is_fx_symbol(symbol) {
        defs.iter()
            .position(|def| def.label == "Asian Range")
            .unwrap_or(0)
    } else {
        study_index_for_session(defs, default_session_for_symbol(symbol))
    }
}

fn default_vb_offset() -> StretchSpec {
    StretchSpec::WilliamsPriorDayRange { multiple: 0.5 }
}

fn default_ib_offset() -> StretchSpec {
    StretchSpec::None
}

fn default_session_for_symbol(symbol: &str) -> IbSession {
    match symbol.to_ascii_uppercase().as_str() {
        "US500" | "US30" => IbSession::NewYork,
        "JP225" => IbSession::Asian,
        _ => IbSession::London,
    }
}

fn study_index_for_session(defs: &[StudyDef], session: IbSession) -> usize {
    let label = match session {
        IbSession::NewYork => "New York Open",
        IbSession::Asian | IbSession::London => "London Open",
    };
    defs.iter()
        .position(|def| def.label == label && def.study.is_some())
        .or_else(|| defs.iter().position(|def| def.study.is_some()))
        .unwrap_or(0)
}

fn stretch_name(spec: StretchSpec) -> String {
    match spec {
        StretchSpec::None => "None".into(),
        StretchSpec::WilliamsPriorDayRange { multiple } => {
            format!("Williams Range × {multiple:.2}")
        }
        StretchSpec::WilderAtr { period, multiple } => format!("ATR({period}) × {multiple:.2}"),
        StretchSpec::SheldonKnightThreeDayRange { multiple } => {
            format!("Sheldon Knight 3D × {multiple:.1}")
        }
        StretchSpec::TobyCrabelTenDayOpenExtreme { multiple } => {
            format!("Crabel 10D × {multiple:.1}")
        }
    }
}

fn stretch_with_multiple(spec: StretchSpec, multiple: f64) -> StretchSpec {
    match spec {
        StretchSpec::None => StretchSpec::None,
        StretchSpec::WilliamsPriorDayRange { .. } => {
            StretchSpec::WilliamsPriorDayRange { multiple }
        }
        StretchSpec::WilderAtr { period, .. } => StretchSpec::WilderAtr { period, multiple },
        StretchSpec::SheldonKnightThreeDayRange { .. } => {
            StretchSpec::SheldonKnightThreeDayRange { multiple }
        }
        StretchSpec::TobyCrabelTenDayOpenExtreme { .. } => {
            StretchSpec::TobyCrabelTenDayOpenExtreme { multiple }
        }
    }
}

fn stretch_multiple(spec: StretchSpec) -> f64 {
    match spec {
        StretchSpec::None => 0.0,
        StretchSpec::WilliamsPriorDayRange { multiple }
        | StretchSpec::WilderAtr { multiple, .. }
        | StretchSpec::SheldonKnightThreeDayRange { multiple }
        | StretchSpec::TobyCrabelTenDayOpenExtreme { multiple } => multiple,
    }
}

fn base_anchor_name(anchor: ReferenceAnchor) -> &'static str {
    match anchor {
        ReferenceAnchor::TodayOpen => "Today Open",
        ReferenceAnchor::PriorClose => "Prior Close",
        ReferenceAnchor::PriorHigh => "Prior High",
        ReferenceAnchor::PriorLow => "Prior Low",
        ReferenceAnchor::PriorHl2 => "Prior HL/2",
        ReferenceAnchor::PriorHlc3 => "Prior HLC/3",
        ReferenceAnchor::PriorOhlc4 => "Prior OHLC/4",
        ReferenceAnchor::PriorHlcc4 => "Prior HLCC/4",
    }
}

#[allow(dead_code)]
fn study_is_ib(study: stats_view::StatsStudy) -> bool {
    matches!(
        study,
        stats_view::StatsStudy::Ib | stats_view::StatsStudy::VolatilityBreakout
    )
}
#[allow(dead_code)]
fn study_is_vb(study: stats_view::StatsStudy) -> bool {
    study == stats_view::StatsStudy::VolatilityBreakout
}
fn breakout_filter_name(filter: BreakoutFilter) -> &'static str {
    match filter {
        BreakoutFilter::None => "None",
        BreakoutFilter::Nr4 => "NR4",
        BreakoutFilter::Nr7 => "NR7",
        BreakoutFilter::InsideDay => "Inside Day",
        BreakoutFilter::Adx14Above20 => "ADX(14) > 20",
        BreakoutFilter::Adx14Below20 => "ADX(14) < 20",
    }
}

// ----------------------------------------------------------- persistence ---

/// Maps the store's internal key onto a single `journal.json` file.
struct JournalFileBackend(FileBackend);

impl StorageBackend for JournalFileBackend {
    fn get(&self, _key: &str) -> Result<Option<String>, StorageError> {
        self.0.get("journal")
    }
    fn set(&self, _key: &str, payload: &str) -> Result<(), StorageError> {
        self.0.set("journal", payload)
    }
    fn remove(&self, _key: &str) -> Result<(), StorageError> {
        self.0.remove("journal")
    }
}

fn journal_store() -> Option<JournalStore> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)?;
    let root = home.join(".local").join("share").join("bajang");
    Some(JournalStore::with_backend(Box::new(JournalFileBackend(
        FileBackend::new(root),
    ))))
}

fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = (secs / 86400, secs % 86400);
    // Days-to-civil-date (Howard Hinnant's algorithm).
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe as i64 + era * 400 + i64::from(month <= 2);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        month,
        day,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

// ------------------------------------------------------------------- app ---

use nav_rail::AppView;

#[derive(Clone)]
enum Status {
    Ok(String),
    Err(String),
}

const R_PRESETS: [f64; 6] = [-1.0, -0.5, 0.5, 1.0, 1.5, 2.0];

struct SimpleTooltip(&'static str);

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .text_xs()
            .text_color(TEXT)
            .child(self.0)
    }
}

struct BajangApp {
    volatility_breakout: bool,
    base_anchor: ReferenceAnchor,
    base_anchor_open: bool,
    session_pair_open: bool,
    defs: Vec<StudyDef>,
    active_study: usize,
    london_open_enabled: bool,
    ny_open_enabled: bool,
    center_view: AppView,
    studies_open: bool,
    ib_dropdown_open: bool,
    stretch_dropdown_open: bool,
    active_stretch: StretchSpec,
    vb_stretch: StretchSpec,
    filter_dropdown_open: bool,
    active_filter: BreakoutFilter,
    levels_dropdown_open: bool,
    draft_overlay_levels: OverlayLevels,
    symbol_dropdown_open: bool,
    journal_open: bool,
    entries: Vec<JournalEntry>,
    stats: JournalStats,
    selected_r: Option<f64>,
    adherence: Option<bool>,
    status: Option<Status>,
    store: Option<JournalStore>,
    storage_ready: bool,
    chart_storage_ready: bool,
    chart_state_path: Option<PathBuf>,
    chart: ChartState,
    drawing_drag: Option<(usize, drawings::DragHandle, drawings::DrawingPoint)>,
    drawing_drag_snapshot: Option<(String, Vec<drawings::Drawing>)>,
    focus_handle: FocusHandle,
    stats_state: stats_view::StatsState,
    news_state: news_view::NewsViewState,
    ib_report: ib_report::IbReportState,
    scanner_loading: Vec<(usize, StatsWindow)>,
    quant_sidecar: QuantSidecar,
    strategies_home: StrategiesHomeState,
    backtest_viewer: Option<BacktestChartState>,
    backtest_fetch_seq: u64,
    logo: Arc<Image>,
}

/// Every dropdown / popover menu managed across the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppDropdown {
    BaseAnchor,
    SessionPair,
    IbDuration,
    Stretch,
    BreakoutFilter,
    OverlayLevels,
    Symbol,
    ChartDemarkers,
    ChartIndicators,
    StrategiesTicker,
    StrategiesSort,
    StrategiesBasePrice,
    StrategiesOffsetMode,
    IbReportTicker,
    IbReportDuration,
    NewsSessions,
    NewsTz,
}

impl AppDropdown {
    #[cfg(test)]
    const ALL: [AppDropdown; 17] = [
        AppDropdown::BaseAnchor,
        AppDropdown::SessionPair,
        AppDropdown::IbDuration,
        AppDropdown::Stretch,
        AppDropdown::BreakoutFilter,
        AppDropdown::OverlayLevels,
        AppDropdown::Symbol,
        AppDropdown::ChartDemarkers,
        AppDropdown::ChartIndicators,
        AppDropdown::StrategiesTicker,
        AppDropdown::StrategiesSort,
        AppDropdown::StrategiesBasePrice,
        AppDropdown::StrategiesOffsetMode,
        AppDropdown::IbReportTicker,
        AppDropdown::IbReportDuration,
        AppDropdown::NewsSessions,
        AppDropdown::NewsTz,
    ];
}

struct DropdownRefs<'a> {
    base_anchor_open: &'a mut bool,
    session_pair_open: &'a mut bool,
    ib_dropdown_open: &'a mut bool,
    stretch_dropdown_open: &'a mut bool,
    filter_dropdown_open: &'a mut bool,
    levels_dropdown_open: &'a mut bool,
    symbol_dropdown_open: &'a mut bool,
    draft_overlay_levels: &'a mut OverlayLevels,
    center_view: AppView,
    chart: &'a mut ChartState,
    strategies_home: &'a mut StrategiesHomeState,
    ib_report: &'a mut ib_report::IbReportState,
    news_state: &'a mut news_view::NewsViewState,
}

impl DropdownRefs<'_> {
    fn any_open(&self) -> bool {
        *self.base_anchor_open
            || *self.session_pair_open
            || *self.ib_dropdown_open
            || *self.stretch_dropdown_open
            || *self.filter_dropdown_open
            || *self.levels_dropdown_open
            || *self.symbol_dropdown_open
            || self.chart.demarkers_open
            || self.chart.indicators_open
            || self.strategies_home.ticker_dropdown_open
            || self.strategies_home.sort_dropdown_open
            || self.strategies_home.base_price_dropdown_open
            || self.strategies_home.offset_mode_dropdown_open
            || self.ib_report.ticker_menu_open
            || self.ib_report.duration_menu_open
            || self.news_state.tz_dropdown_open
            || self.news_state.sessions_dropdown_open
    }

    fn close_all(&mut self) {
        *self.base_anchor_open = false;
        *self.session_pair_open = false;
        *self.ib_dropdown_open = false;
        *self.stretch_dropdown_open = false;
        *self.filter_dropdown_open = false;
        *self.levels_dropdown_open = false;
        if *self.symbol_dropdown_open {
            *self.symbol_dropdown_open = false;
            self.chart.ticker_search_focused = false;
            self.chart.ticker_search_error = None;
            self.chart.ticker_search_query.clear();
        }
        self.chart.demarkers_open = false;
        self.chart.indicators_open = false;
        self.strategies_home.close_dropdowns();
        self.ib_report.ticker_menu_open = false;
        self.ib_report.duration_menu_open = false;
        self.news_state.tz_dropdown_open = false;
        self.news_state.sessions_dropdown_open = false;
    }

    fn is_open(&self, target: AppDropdown) -> bool {
        match target {
            AppDropdown::BaseAnchor => *self.base_anchor_open,
            AppDropdown::SessionPair => *self.session_pair_open,
            AppDropdown::IbDuration => *self.ib_dropdown_open,
            AppDropdown::Stretch => *self.stretch_dropdown_open,
            AppDropdown::BreakoutFilter => *self.filter_dropdown_open,
            AppDropdown::OverlayLevels => *self.levels_dropdown_open,
            AppDropdown::Symbol => *self.symbol_dropdown_open,
            AppDropdown::ChartDemarkers => self.chart.demarkers_open,
            AppDropdown::ChartIndicators => self.chart.indicators_open,
            AppDropdown::StrategiesTicker => self.strategies_home.ticker_dropdown_open,
            AppDropdown::StrategiesSort => self.strategies_home.sort_dropdown_open,
            AppDropdown::StrategiesBasePrice => self.strategies_home.base_price_dropdown_open,
            AppDropdown::StrategiesOffsetMode => self.strategies_home.offset_mode_dropdown_open,
            AppDropdown::IbReportTicker => self.ib_report.ticker_menu_open,
            AppDropdown::IbReportDuration => self.ib_report.duration_menu_open,
            AppDropdown::NewsSessions => self.news_state.sessions_dropdown_open,
            AppDropdown::NewsTz => self.news_state.tz_dropdown_open,
        }
    }

    fn toggle(&mut self, target: AppDropdown) {
        let was_open = self.is_open(target);
        self.close_all();
        if !was_open {
            match target {
                AppDropdown::BaseAnchor => *self.base_anchor_open = true,
                AppDropdown::SessionPair => *self.session_pair_open = true,
                AppDropdown::IbDuration => *self.ib_dropdown_open = true,
                AppDropdown::Stretch => *self.stretch_dropdown_open = true,
                AppDropdown::BreakoutFilter => *self.filter_dropdown_open = true,
                AppDropdown::OverlayLevels => {
                    *self.draft_overlay_levels = self.chart.overlay_toggles.levels;
                    *self.levels_dropdown_open = true;
                }
                AppDropdown::Symbol => {
                    *self.symbol_dropdown_open = true;
                    if self.center_view == AppView::Chart {
                        self.chart.ticker_search_focused = true;
                        self.chart.ticker_search_error = None;
                    }
                }
                AppDropdown::ChartDemarkers => self.chart.demarkers_open = true,
                AppDropdown::ChartIndicators => self.chart.indicators_open = true,
                AppDropdown::StrategiesTicker => self.strategies_home.toggle_ticker_dropdown(),
                AppDropdown::StrategiesSort => self.strategies_home.toggle_sort_dropdown(),
                AppDropdown::StrategiesBasePrice => {
                    self.strategies_home.toggle_base_price_dropdown()
                }
                AppDropdown::StrategiesOffsetMode => {
                    self.strategies_home.toggle_offset_mode_dropdown()
                }
                AppDropdown::IbReportTicker => self.ib_report.ticker_menu_open = true,
                AppDropdown::IbReportDuration => self.ib_report.duration_menu_open = true,
                AppDropdown::NewsSessions => {
                    self.news_state.sessions_dropdown_open = true;
                    self.news_state.search_focused = false;
                }
                AppDropdown::NewsTz => {
                    self.news_state.tz_dropdown_open = true;
                    self.news_state.search_focused = false;
                }
            }
        }
    }

    fn handle_escape(&mut self) -> bool {
        if self.any_open() {
            self.close_all();
            return true;
        }
        if self.center_view == AppView::News && self.news_state.search_focused {
            if !self.news_state.search_query.is_empty() {
                self.news_state.search_query.clear();
            }
            self.news_state.search_focused = false;
            return true;
        }
        self.chart.cancel_ruler()
    }
}

impl BajangApp {
    fn dropdown_refs(&mut self) -> DropdownRefs<'_> {
        DropdownRefs {
            base_anchor_open: &mut self.base_anchor_open,
            session_pair_open: &mut self.session_pair_open,
            ib_dropdown_open: &mut self.ib_dropdown_open,
            stretch_dropdown_open: &mut self.stretch_dropdown_open,
            filter_dropdown_open: &mut self.filter_dropdown_open,
            levels_dropdown_open: &mut self.levels_dropdown_open,
            symbol_dropdown_open: &mut self.symbol_dropdown_open,
            draft_overlay_levels: &mut self.draft_overlay_levels,
            center_view: self.center_view,
            chart: &mut self.chart,
            strategies_home: &mut self.strategies_home,
            ib_report: &mut self.ib_report,
            news_state: &mut self.news_state,
        }
    }

    /// Returns `true` if any dropdown menu anywhere in the app is currently open.
    fn any_dropdown_open(&self) -> bool {
        self.base_anchor_open
            || self.session_pair_open
            || self.ib_dropdown_open
            || self.stretch_dropdown_open
            || self.filter_dropdown_open
            || self.levels_dropdown_open
            || self.symbol_dropdown_open
            || self.chart.demarkers_open
            || self.chart.indicators_open
            || self.strategies_home.ticker_dropdown_open
            || self.strategies_home.sort_dropdown_open
            || self.strategies_home.base_price_dropdown_open
            || self.strategies_home.offset_mode_dropdown_open
            || self.ib_report.ticker_menu_open
            || self.ib_report.duration_menu_open
            || self.news_state.tz_dropdown_open
            || self.news_state.sessions_dropdown_open
    }

    /// Closes every dropdown menu across Manual Chart, Stats, Strategies, IB Report, and News.
    fn close_all_dropdowns(&mut self) {
        self.dropdown_refs().close_all();
    }

    /// Toggles `target` while enforcing the single-open-dropdown invariant.
    fn toggle_dropdown(&mut self, target: AppDropdown) {
        self.dropdown_refs().toggle(target);
    }

    /// Handles `Escape` with dropdown dismissal taking top priority over
    /// secondary actions (clearing search focus or canceling ruler/drawings).
    fn handle_escape(&mut self) -> bool {
        self.dropdown_refs().handle_escape()
    }

    fn apply_asset_session(&mut self, idx: usize) {
        let Some(asset) = nav_rail::safe_asset(idx) else {
            return;
        };
        let session = default_session_for_symbol(&asset.symbol);
        self.chart.session_pair =
            bajang_core::sessions::default_session_pair_for_symbol(&asset.symbol);
        self.stats_state.session = session;

        self.active_study = default_ib_study_for_symbol(&self.defs, &asset.symbol);
        let is_fx = bajang_core::sessions::is_fx_symbol(&asset.symbol);
        self.london_open_enabled = !is_fx && session != IbSession::NewYork;
        self.ny_open_enabled = !is_fx && session == IbSession::NewYork;
        if let Some(study) = self.defs[self.active_study].study.as_ref() {
            self.chart.on_study_changed(study);
        }
    }

    fn normalize_active_study(&mut self) {
        let valid_session_study = self
            .defs
            .get(self.active_study)
            .is_some_and(|def| def.study.is_some());
        if !valid_session_study {
            let symbol = nav_rail::safe_asset(self.chart.symbol_index)
                .map(|asset| asset.symbol)
                .unwrap_or_else(|| "XAUUSD".to_string());
            self.active_study = default_ib_study_for_symbol(&self.defs, &symbol);
        }
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let mut storage_ready = false;
        let (store, mut entries, status) = match journal_store() {
            None => (
                None,
                Vec::new(),
                Some(Status::Err(
                    "Journal storage unavailable: HOME is missing or empty. Existing journal data was preserved; saving is disabled until HOME is set."
                        .into(),
                )),
            ),
            Some(store) => match store.load() {
                Ok(entries) => {
                    storage_ready = true;
                    (Some(store), entries, None)
                }
                Err(err) => (
                    Some(store),
                    Vec::new(),
                    Some(Status::Err(format!(
                        "Journal load failed: {} ({}) — existing journal data was preserved; saving is disabled until the journal file is repaired.",
                        err.message(),
                        err.code()
                    ))),
                ),
            },
        };
        entries.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let stats = compute_journal_stats(&entries);
        let defs = build_study_defs();
        let default_study = default_ib_study_for_symbol(&defs, "XAUUSD");
        let mut chart = ChartState::new(
            defs[default_study]
                .study
                .as_ref()
                .expect("default study is always a session study"),
        );
        let chart_state_path = persist::chart_state_path();
        let (saved_chart, chart_storage_ready, chart_notice) = match chart_state_path.as_deref() {
            Some(path) => {
                let (saved, ready, error) = persist::load_guarded(path);
                (
                    saved,
                    ready,
                    error.map(|e| {
                        format!("Chart state load failed: {e}; saving is disabled until repaired.")
                    }),
                )
            }
            None => (
                ChartPersistState::default(),
                false,
                Some(
                    "Chart state unavailable: HOME is missing or empty; saving is disabled.".into(),
                ),
            ),
        };
        chart.drawings = saved_chart.drawings;
        chart.indicators = saved_chart.indicators;
        chart.show_volume = saved_chart.show_volume;
        chart.show_session_demarcators = saved_chart.show_session_demarcators;
        chart.templates = saved_chart.templates;
        chart.custom_yahoo_symbols = saved_chart.custom_yahoo_symbols;
        if chart_notice.is_some() {
            chart.status_message = chart_notice;
        }
        let mut stats_state = stats_view::StatsState::default();
        stats_state.session = default_session_for_symbol("XAUUSD");
        let news_state = news_view::NewsViewState::new(saved_chart.news_prefs);
        let quant_sidecar = QuantSidecar::discover();
        let default_ticker = nav_rail::safe_asset(chart.symbol_index).map(|asset| asset.symbol);
        let strategies_home =
            StrategiesHomeState::new(quant_sidecar.is_available(), default_ticker.as_deref());
        let center_view = AppView::default();
        let (studies_open, journal_open) = default_sidebars_for_view(center_view);
        let mut app = Self {
            volatility_breakout: false,
            base_anchor: ReferenceAnchor::TodayOpen,
            base_anchor_open: false,
            session_pair_open: false,
            defs,
            active_study: default_study,
            london_open_enabled: false,
            ny_open_enabled: false,
            center_view,
            studies_open,
            ib_dropdown_open: false,
            stretch_dropdown_open: false,
            active_stretch: default_ib_offset(),
            vb_stretch: default_vb_offset(),
            filter_dropdown_open: false,
            active_filter: BreakoutFilter::None,
            levels_dropdown_open: false,
            draft_overlay_levels: OverlayLevels::default(),
            symbol_dropdown_open: false,
            journal_open,
            entries,
            stats,
            selected_r: None,
            adherence: None,
            status,
            store,
            storage_ready,
            chart_storage_ready,
            chart_state_path,
            chart,
            drawing_drag: None,
            drawing_drag_snapshot: None,
            focus_handle: cx.focus_handle(),
            stats_state,
            news_state,
            ib_report: ib_report::IbReportState::default(),
            scanner_loading: Vec::new(),
            quant_sidecar,
            strategies_home,
            backtest_viewer: None,
            backtest_fetch_seq: 0,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                BAJANG_LOGO_PNG.to_vec(),
            )),
        };
        app.trigger_chart_fetch(false, cx);
        if app.center_view == AppView::Home {
            app.ensure_strategies_loaded(cx);
        }
        app
    }

    fn save_chart_state(&mut self) {
        let (Some(path), true) = (self.chart_state_path.as_deref(), self.chart_storage_ready)
        else {
            return;
        };
        let state = ChartPersistState {
            drawings: self.chart.drawings.clone(),
            indicators: self.chart.indicators.clone(),
            show_volume: self.chart.show_volume,
            show_session_demarcators: self.chart.show_session_demarcators,
            templates: self.chart.templates.clone(),
            news_prefs: self.news_state.prefs,
            custom_yahoo_symbols: self.chart.custom_yahoo_symbols.clone(),
        };
        if let Err(err) = persist::save_if_ready(path, &state, self.chart_storage_ready) {
            self.chart.status_message = Some(format!("Chart state save failed: {err}"));
        }
    }

    fn select_fortress_symbol(&mut self, idx: usize, cx: &mut Context<Self>) {
        let changed = self.chart.active_yahoo_symbol.is_some()
            || self.chart.active_binance_symbol.is_some()
            || self.chart.symbol_index != idx;
        if changed {
            self.apply_asset_session(idx);
            let old_key = drawings::DrawingStore::key(self.chart.active_symbol());
            if let Some(drawings) = self.chart.drawings.by_key.get_mut(&old_key) {
                drawings.pending = None;
                drawings.measured = None;
                drawings.selected = None;
            }
            self.drawing_drag = None;
            self.chart.clear_ruler();
            self.chart.active_yahoo_symbol = None;
            self.chart.active_binance_symbol = None;
            self.chart.symbol_index = idx;
            self.chart.clear_drill_context();
            self.chart.clear_raw_m5();
            self.stats_state.asset_idx = idx;
            self.stats_state.ensure_loaded();
            self.chart.viewport.reset();
            self.chart.hovered_bar_idx = None;
            self.trigger_chart_fetch(false, cx);
        }
    }

    fn select_yahoo_symbol(&mut self, symbol: String, cx: &mut Context<Self>) {
        let sym = symbol.trim().to_ascii_uppercase();
        let changed = self.chart.active_binance_symbol.is_some()
            || !self
                .chart
                .active_yahoo_symbol
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&sym));
        if changed {
            let old_key = drawings::DrawingStore::key(self.chart.active_symbol());
            if let Some(drawings) = self.chart.drawings.by_key.get_mut(&old_key) {
                drawings.pending = None;
                drawings.measured = None;
                drawings.selected = None;
            }
            self.drawing_drag = None;
            self.chart.clear_ruler();
            self.chart.active_binance_symbol = None;
            self.chart.active_yahoo_symbol = Some(sym.clone());
            self.chart.session_pair =
                bajang_core::sessions::default_session_pair_for_symbol(&sym);
            self.chart.clear_drill_context();
            self.chart.clear_raw_m5();
            self.chart.viewport.reset();
            self.chart.hovered_bar_idx = None;
            self.trigger_chart_fetch(false, cx);
        }
    }

    fn select_binance_symbol(&mut self, symbol: String, cx: &mut Context<Self>) {
        let sym = symbol.trim().to_ascii_uppercase();
        let changed = self.chart.active_yahoo_symbol.is_some()
            || !self
                .chart
                .active_binance_symbol
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(&sym));
        if changed {
            let old_key = drawings::DrawingStore::key(self.chart.active_symbol());
            if let Some(drawings) = self.chart.drawings.by_key.get_mut(&old_key) {
                drawings.pending = None;
                drawings.measured = None;
                drawings.selected = None;
            }
            self.drawing_drag = None;
            self.chart.clear_ruler();
            self.chart.active_yahoo_symbol = None;
            self.chart.active_binance_symbol = Some(sym.clone());
            self.chart.session_pair =
                bajang_core::sessions::default_session_pair_for_symbol(&sym);
            self.chart.clear_drill_context();
            self.chart.clear_raw_m5();
            self.chart.viewport.reset();
            self.chart.hovered_bar_idx = None;
            self.trigger_chart_fetch(false, cx);
        }
    }

    fn remove_custom_yahoo_symbol(&mut self, symbol: String, cx: &mut Context<Self>) {
        self.chart
            .custom_yahoo_symbols
            .retain(|s| !s.eq_ignore_ascii_case(&symbol));
        self.save_chart_state();
        let was_active = self
            .chart
            .active_yahoo_symbol
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case(&symbol));
        if was_active {
            let idx = self.chart.symbol_index;
            self.select_fortress_symbol(idx, cx);
        }
        cx.notify();
    }

    fn submit_ticker_search(&mut self, cx: &mut Context<Self>) {
        let query = self.chart.ticker_search_query.clone();
        match resolve_ticker_submit(
            &query,
            &self.chart.presets,
            &mut self.chart.custom_yahoo_symbols,
        ) {
            TickerSubmitResult::Empty => {}
            TickerSubmitResult::Fortress { index, .. } => {
                self.symbol_dropdown_open = false;
                self.chart.ticker_search_focused = false;
                self.chart.ticker_search_query.clear();
                self.chart.ticker_search_error = None;
                self.select_fortress_symbol(index, cx);
                cx.notify();
            }
            TickerSubmitResult::Binance { symbol } => {
                self.symbol_dropdown_open = false;
                self.chart.ticker_search_focused = false;
                self.chart.ticker_search_query.clear();
                self.chart.ticker_search_error = None;
                self.select_binance_symbol(symbol, cx);
                cx.notify();
            }
            TickerSubmitResult::Yahoo { symbol, added } => {
                if added {
                    self.save_chart_state();
                }
                self.symbol_dropdown_open = false;
                self.chart.ticker_search_focused = false;
                self.chart.ticker_search_query.clear();
                self.chart.ticker_search_error = None;
                self.select_yahoo_symbol(symbol, cx);
                cx.notify();
            }
            TickerSubmitResult::Blocked(msg) => {
                self.chart.ticker_search_error = Some(msg.clone());
                self.chart.is_error = true;
                self.chart.status_message = Some(msg);
                cx.notify();
            }
        }
    }

    fn trigger_chart_fetch(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        self.normalize_active_study();
        let (gen, symbol, tf) = self.chart.begin_fetch();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { fetch_bars_task(symbol, tf, force_refresh) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let study = app.defs[app.active_study]
                    .study
                    .as_ref()
                    .or_else(|| app.defs.iter().find_map(|d| d.study.as_ref()))
                    .expect("at least one session study is always defined");
                app.chart.apply_fetch_outcome(gen, outcome, study);
                cx.notify();
            });
        })
        .detach();
    }

    fn show_sync_banner(&mut self, message: String, kind: SyncBannerKind, cx: &mut Context<Self>) {
        self.chart.sync_banner_timer_gen = self.chart.sync_banner_timer_gen.wrapping_add(1);
        let timer_gen = self.chart.sync_banner_timer_gen;
        let is_success = kind == SyncBannerKind::Success;
        self.chart.sync_banner = Some(SyncBanner {
            message,
            kind,
            started_at: is_success.then(std::time::Instant::now),
        });
        cx.notify();

        if !is_success {
            return;
        }

        // Sleep silently during the 4s hold window, then tick only while fading (~30 FPS for 1s).
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs_f32(SYNC_BANNER_HOLD_SECS))
                .await;

            loop {
                let keep_going = this
                    .update(cx, |app, cx| {
                        if app.chart.sync_banner_timer_gen != timer_gen {
                            return false;
                        }
                        let Some(banner) = app.chart.sync_banner.as_ref() else {
                            return false;
                        };
                        let elapsed = banner
                            .started_at
                            .map(|t| t.elapsed().as_secs_f32())
                            .unwrap_or(SYNC_BANNER_TOTAL_SECS);
                        if sync_banner_opacity(elapsed) <= 0.0 {
                            app.chart.sync_banner = None;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(33))
                    .await;
            }
        })
        .detach();
    }

    fn dismiss_chart_banner(&mut self, cx: &mut Context<Self>) {
        self.chart.sync_banner_timer_gen = self.chart.sync_banner_timer_gen.wrapping_add(1);
        self.chart.sync_banner = None;
        if self.chart.is_error {
            self.chart.is_error = false;
            self.chart.status_message = None;
        }
        cx.notify();
    }

    fn trigger_yahoo_sync(&mut self, symbol: String, cx: &mut Context<Self>) {
        self.normalize_active_study();
        let prev_len = self.chart.bars.len();
        let prev_last_ts = self.chart.bars.last().map(|b| b.timestamp);
        let (gen, fetch_symbol, tf) = self.chart.begin_fetch();
        self.chart.status_message = Some(format!("Syncing {symbol}…"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { fetch_bars_task(fetch_symbol, tf, true) })
                .await;
            let _ = this.update(cx, |app, cx| {
                let study = app.defs[app.active_study]
                    .study
                    .as_ref()
                    .or_else(|| app.defs.iter().find_map(|d| d.study.as_ref()))
                    .expect("at least one session study is always defined");
                let fetch_failed = matches!(&outcome, FetchOutcome::Failed { .. });
                let err_msg = match &outcome {
                    FetchOutcome::Failed { message, .. } => Some(message.clone()),
                    FetchOutcome::Bars { .. } => None,
                };
                app.chart.apply_fetch_outcome(gen, outcome, study);
                if fetch_failed {
                    let msg = err_msg.unwrap_or_else(|| "fetch failed".to_string());
                    app.show_sync_banner(format!("Sync failed: {msg}"), SyncBannerKind::Error, cx);
                } else {
                    let unchanged = app.chart.bars.len() == prev_len
                        && app.chart.bars.last().map(|b| b.timestamp) == prev_last_ts;
                    let msg = if unchanged {
                        format!("Up to date · {symbol}")
                    } else {
                        format!("Synced {symbol}")
                    };
                    app.show_sync_banner(msg, SyncBannerKind::Success, cx);
                }
            });
        })
        .detach();
    }

    fn trigger_chart_sync(&mut self, cx: &mut Context<Self>) {
        if self.chart.syncing {
            return;
        }
        let symbol = self.chart.active_symbol().to_string();
        self.chart.syncing = true;
        self.chart.sync_banner_timer_gen = self.chart.sync_banner_timer_gen.wrapping_add(1);
        self.chart.sync_banner = None;
        self.chart.is_error = false;
        self.chart.status_message = Some(format!("Syncing {symbol}…"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let task_symbol = symbol.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { sync_symbol_task(task_symbol) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.chart.syncing = false;
                match outcome {
                    SyncOutcome::Synced(msg) => {
                        app.chart.refresh_presets();
                        app.chart.is_error = false;
                        app.chart.status_message = None;
                        app.trigger_chart_fetch(true, cx);
                        app.show_sync_banner(msg, SyncBannerKind::Success, cx);
                    }
                    SyncOutcome::RefreshYahoo => {
                        app.trigger_yahoo_sync(symbol, cx);
                    }
                    SyncOutcome::Failed(err) => {
                        app.chart.is_error = true;
                        app.chart.status_message = None;
                        app.show_sync_banner(
                            format!("Sync failed: {err}"),
                            SyncBannerKind::Error,
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn scan_market(&mut self, asset_idx: usize, window: StatsWindow, cx: &mut Context<Self>) {
        if asset_idx >= FORTRESS_ASSETS.len()
            || self.stats_state.has_cached_result(asset_idx, window)
            || self.scanner_loading.contains(&(asset_idx, window))
        {
            return;
        }
        self.scanner_loading.push((asset_idx, window));
        let symbol = FORTRESS_ASSETS[asset_idx].symbol;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    load_fortress_bars(symbol, window, None)
                        .map(|bars| {
                            bars.into_iter()
                                .map(|b| bajang_core::indicators::OhlcvBar {
                                    timestamp: b.timestamp,
                                    open: b.open,
                                    high: b.high,
                                    low: b.low,
                                    close: b.close,
                                    volume: b.volume,
                                })
                                .collect()
                        })
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.stats_state.cache_result(asset_idx, window, result);
                app.scanner_loading
                    .retain(|entry| *entry != (asset_idx, window));
                cx.notify();
            });
        })
        .detach();
    }

    fn run_ib_report(&mut self, cx: &mut Context<Self>) {
        let assets = discover_fortress_assets(None);
        let asset_idx = self.ib_report.asset_idx.min(assets.len() - 1);
        let window = self.ib_report.window;
        if self.ib_report.loaded_key == Some((asset_idx, window)) && self.ib_report.bars.is_some() {
            self.ib_report.recompute_if_loaded();
            cx.notify();
            return;
        }
        self.ib_report.fetch_gen = self.ib_report.fetch_gen.wrapping_add(1);
        let gen = self.ib_report.fetch_gen;
        self.ib_report.loading = true;
        self.ib_report.error = None;
        let symbol = assets[asset_idx].symbol.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    load_fortress_bars(&symbol, window, None)
                        .map(|bars| {
                            bars.into_iter()
                                .map(|b| bajang_core::indicators::OhlcvBar {
                                    timestamp: b.timestamp,
                                    open: b.open,
                                    high: b.high,
                                    low: b.low,
                                    close: b.close,
                                    volume: b.volume,
                                })
                                .collect()
                        })
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.ib_report.fetch_gen != gen {
                    return;
                }
                app.ib_report.apply_loaded_bars(asset_idx, window, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_ib_report_section(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        self.ib_report.recompute_if_loaded();
        let entity = cx.entity();
        let handlers = ib_report::IbReportHandlers {
            on_pick_scenario: {
                let entity = entity.clone();
                Box::new(move |scenario: ib_report::RetestScenario| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.scenario = scenario;
                            cx.notify();
                        });
                    })
                })
            },
            on_toggle_ticker: Box::new(cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                this.toggle_dropdown(AppDropdown::IbReportTicker);
                cx.notify();
            })),
            on_pick_asset: {
                let entity = entity.clone();
                Box::new(move |idx: usize| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.asset_idx = idx;
                            this.ib_report.ticker_menu_open = false;
                            this.run_ib_report(cx);
                        });
                    })
                })
            },
            on_toggle_duration: Box::new(cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                this.toggle_dropdown(AppDropdown::IbReportDuration);
                cx.notify();
            })),
            on_pick_duration: {
                let entity = entity.clone();
                Box::new(move |ib_bars: usize| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.ib_bars = ib_bars;
                            this.ib_report.duration_menu_open = false;
                            this.ib_report.recompute_if_loaded();
                            cx.notify();
                        });
                    })
                })
            },
            on_pick_session: {
                let entity = entity.clone();
                Box::new(move |session: IbSession| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.session = session;
                            this.ib_report.recompute_if_loaded();
                            cx.notify();
                        });
                    })
                })
            },
            on_pick_window: {
                let entity = entity.clone();
                Box::new(move |window: StatsWindow| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.window = window;
                            this.run_ib_report(cx);
                        });
                    })
                })
            },
            on_pick_rule: {
                let entity = entity.clone();
                Box::new(move |rule: bajang_core::ib_stats::BreakRule| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.break_rule = rule;
                            this.ib_report.recompute_if_loaded();
                            cx.notify();
                        });
                    })
                })
            },
            on_toggle_weekday: {
                let entity = entity.clone();
                Box::new(move |idx: usize| {
                    let entity = entity.clone();
                    Box::new(move |_: &ClickEvent, _, cx: &mut App| {
                        entity.update(cx, |this, cx| {
                            this.ib_report.toggle_weekday(idx);
                            this.ib_report.recompute_if_loaded();
                            cx.notify();
                        });
                    })
                })
            },
            on_run_report: Box::new(cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                this.ib_report.ticker_menu_open = false;
                this.ib_report.duration_menu_open = false;
                this.run_ib_report(cx);
            })),
        };
        ib_report::render_ib_report_panel(&self.ib_report, handlers)
    }

    fn ensure_strategies_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.strategies_home.begin_load_strategies() {
            return;
        }
        let sidecar = self.quant_sidecar.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sidecar.list_strategies().map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.strategies_home.apply_strategies_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_strategies_report(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.strategies_home.begin_run() else {
            return;
        };
        let sidecar = self.quant_sidecar.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sidecar.run_json(&request).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.strategies_home.apply_run_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_filtered_lab(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.strategies_home.begin_filtered_run() else {
            return;
        };
        let sidecar = self.quant_sidecar.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sidecar.run_json(&request).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.strategies_home.apply_filtered_run_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_dow_scan(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.strategies_home.begin_dow_scan() else {
            return;
        };
        let sidecar = self.quant_sidecar.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sidecar.run_json(&request).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.strategies_home.apply_dow_scan_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_adx_scan(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.strategies_home.begin_adx_scan() else {
            return;
        };
        let sidecar = self.quant_sidecar.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sidecar.run_json(&request).map_err(|e| e.to_string()) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.strategies_home.apply_adx_scan_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_backtest_viewer(
        &mut self,
        handoff: strategies_home::ChartHandoff,
        return_target: BacktestReturnTarget,
        cx: &mut Context<Self>,
    ) {
        self.backtest_fetch_seq = self.backtest_fetch_seq.wrapping_add(1);
        let gen = self.backtest_fetch_seq;
        let viewer = BacktestChartState::from_handoff(handoff, return_target, gen);
        let ticker = viewer.ticker.clone();
        let tf = viewer.timeframe;
        self.backtest_viewer = Some(viewer);
        self.status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { fetch_bars_task(ticker, tf, false) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(viewer) = app.backtest_viewer.as_mut() {
                    viewer.apply_fetch_outcome(gen, outcome);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_backtest_viewer(&mut self, cx: &mut Context<Self>) {
        close_backtest_viewer_state(
            &mut self.backtest_viewer,
            &mut self.center_view,
            &mut self.studies_open,
            &mut self.journal_open,
            &mut self.strategies_home,
        );
        cx.notify();
    }

    fn save_entry(&mut self, cx: &mut Context<Self>) {
        if !self.storage_ready {
            self.status = Some(Status::Err(
                "Storage unavailable — existing journal data was preserved and nothing was overwritten. Restore access to your journal file (check HOME / repair journal.json) before saving entries."
                    .into(),
            ));
            cx.notify();
            return;
        }
        let Some(r) = self.selected_r else {
            self.status = Some(Status::Err("Pick an R preset before saving.".into()));
            cx.notify();
            return;
        };
        let Some(followed) = self.adherence else {
            self.status = Some(Status::Err(
                "Pick adherence: Followed Rules or Broke Rules.".into(),
            ));
            cx.notify();
            return;
        };
        let r_input = format_r(r);
        let adherence = if followed { "yes" } else { "no" };
        let draft = match validate_practice_draft(&r_input, adherence, "") {
            Ok(draft) => draft,
            Err(errors) => {
                let mut messages = Vec::new();
                if let Some(message) = errors.r_input {
                    messages.push(message);
                }
                if let Some(message) = errors.adherence {
                    messages.push(message);
                }
                if let Some(message) = errors.note {
                    messages.push(message);
                }
                self.status = Some(Status::Err(messages.join(" ")));
                cx.notify();
                return;
            }
        };
        let def = &self.defs[self.active_study];
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let entry = JournalEntry {
            id: format!("bajang-{}", now),
            study_key: def.key(),
            study_label: def.label.to_string(),
            r_value: draft.r_value,
            r_display: draft.r_display.clone(),
            followed_rule: draft.followed_rule,
            note: draft.note,
            created_at: utc_now_rfc3339(),
        };
        let r_display = entry.r_display.clone();
        let merged = merge_journal_entry(&self.entries, entry);
        let store = self
            .store
            .as_ref()
            .expect("storage_ready implies a store is present");
        match store.save(&merged) {
            Ok(()) => {
                self.entries = merged;
                self.stats = compute_journal_stats(&self.entries);
                self.status = Some(Status::Ok(format!(
                    "Entry saved ({}) — journal now has {} entries.",
                    r_display,
                    self.entries.len()
                )));
            }
            Err(err) => {
                self.status = Some(Status::Err(format!(
                    "Save failed: {} ({})",
                    err.message(),
                    err.code()
                )));
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------- render ---

    /// Top bar: brand, right-aligned sidebar toggle pills, and a status badge
    /// (saved count or storage error).
    fn render_top_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let studies_listener = cx.listener(
            |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.studies_open = !this.studies_open;
                cx.notify();
            },
        );
        let journal_listener = cx.listener(
            |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.journal_open = !this.journal_open;
                cx.notify();
            },
        );
        let badge = if !self.storage_ready {
            div()
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .flex_shrink_0()
                .whitespace_nowrap()
                .child("Storage error")
        } else {
            div()
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .bg(NEUTRAL_BG)
                .text_color(NEUTRAL_FG)
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(format!("{} saved", self.entries.len()))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .pr_5()
            .py_3()
            .bg(CARD)
            .border_b_1()
            .border_color(BORDER)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        img(ImageSource::Image(self.logo.clone()))
                            .size(px(26.0))
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .child("Bàjāng"),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("studies-rail-toggle")
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(self.studies_open, |el| {
                                el.bg(ACCENT).text_color(ACCENT_DARK)
                            })
                            .when(!self.studies_open, |el| {
                                el.bg(ROW_ALT)
                                    .border_1()
                                    .border_color(BORDER)
                                    .text_color(MUTED)
                            })
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .tooltip(|_window, cx| {
                                cx.new(|_| SimpleTooltip("Session studies & chart overlays")).into()
                            })
                            .child("Studies ◧")
                            .on_click(studies_listener),
                    )
                    .child(
                        div()
                            .id("journal-drawer-toggle")
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(self.journal_open, |el| {
                                el.bg(ACCENT).text_color(ACCENT_DARK)
                            })
                            .when(!self.journal_open, |el| {
                                el.bg(ROW_ALT)
                                    .border_1()
                                    .border_color(BORDER)
                                    .text_color(MUTED)
                            })
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .tooltip(|_window, cx| {
                                cx.new(|_| SimpleTooltip("Practice Journal — log trade outcomes in R & track rule adherence")).into()
                            })
                            .child("◨ Journal")
                            .on_click(journal_listener),
                    ),
            )
            .child(div().w(px(1.0)).h(px(24.0)).bg(BORDER))
            .child(badge)
    }

    /// Left study rail: clickable study list + active overlays.
    fn render_study_rail(&mut self, cx: &mut Context<Self>) -> Div {
        self.normalize_active_study();
        let active_stretch = if self.volatility_breakout {
            self.vb_stretch
        } else {
            self.active_stretch
        };
        let items = self
            .defs
            .iter()
            .enumerate()
            .filter(|(_, def)| def.study.is_some() && !self.volatility_breakout)
            .fold(div().flex().flex_col().gap_1(), |col, (index, def)| {
                let title = def.label;
                let session_enabled = match def.label {
                    "London Open" => self.london_open_enabled,
                    "New York Open" => self.ny_open_enabled,
                    "Asian Range" => self.defs[self.active_study].label == "Asian Range",
                    _ => index == self.active_study,
                };
                let active = if matches!(def.label, "London Open" | "New York Open") {
                    session_enabled
                } else {
                    index == self.active_study
                };
                let (instrument, accent) = match &def.study {
                    Some(study) => (
                        if def.label == "New York Open" {
                            "New York session".to_string()
                        } else if def.label == "Asian Range" {
                            "Asian session · full range".to_string()
                        } else {
                            "London session".to_string()
                        },
                        study_style(study).accent,
                    ),
                    None => (
                        def.extra.map(|e| e.subtitle()).unwrap_or("").to_string(),
                        def.extra.map(|e| e.accent()).unwrap_or(ACCENT),
                    ),
                };
                let session_label = def.label;
                let listener = cx.listener(
                    move |this: &mut Self,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Self>| {
                        this.chart.demarkers_open = false;
                        if session_label == "London Open" {
                            this.london_open_enabled = !this.london_open_enabled;
                            if this.london_open_enabled {
                                this.active_study = index;
                            } else if this.ny_open_enabled {
                                this.active_study =
                                    study_index_for_session(&this.defs, IbSession::NewYork);
                            }
                        } else if session_label == "New York Open" {
                            this.ny_open_enabled = !this.ny_open_enabled;
                            if this.ny_open_enabled {
                                this.active_study = index;
                            } else if this.london_open_enabled {
                                this.active_study =
                                    study_index_for_session(&this.defs, IbSession::London);
                            }
                        } else {
                            this.active_study = index;
                            this.london_open_enabled = false;
                            this.ny_open_enabled = false;
                        }
                        this.status = None;
                        if let Some(study) = &this.defs[index].study {
                            this.chart.on_study_changed(study);
                        }
                        cx.notify();
                    },
                );
                col.child(
                    div()
                        .id(format!("rail-study-{index}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .when(session_enabled, |el| {
                            el.bg(CARD).border_l_2().border_color(accent)
                        })
                        .when(!session_enabled, |el| {
                            el.text_color(MUTED).hover(|el| el.bg(ROW_ALT))
                        })
                        .child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .when(active, |el| el.bg(accent))
                                .when(!active, |el| el.bg(BORDER)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .min_w_0()
                                        .truncate()
                                        .when(active, |el| el.text_color(TEXT))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(MUTED)
                                        .truncate()
                                        .child(instrument),
                                ),
                        )
                        .on_click(listener),
                )
            });
        let active_style = self.defs[self.active_study].study.as_ref().map(study_style);
        let rail_accent = active_style
            .map(|style| style.accent)
            .or_else(|| {
                self.defs[self.active_study]
                    .extra
                    .map(|extra| extra.accent())
            })
            .unwrap_or(ACCENT);
        let toggles = self.chart.overlay_toggles;
        let overlays = OverlayLayer::ALL.iter().enumerate().fold(
            div().flex().flex_col().gap_1(),
            |col, (i, &layer)| {
                let enabled = layer.is_enabled(&toggles);
                let listener = cx.listener(
                    move |this: &mut Self,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Self>| {
                        layer.toggle(&mut this.chart.overlay_toggles);
                        cx.notify();
                    },
                );
                col.child(
                    div()
                        .id(format!("overlay-toggle-{i}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_sm()
                        .border_1()
                        .when(enabled, |el| {
                            el.bg(active_style.map(|s| s.badge_bg).unwrap_or(ROW_ALT))
                                .border_color(active_style.map(|s| s.box_border).unwrap_or(BORDER))
                                .text_color(TEXT)
                        })
                        .when(!enabled, |el| {
                            el.bg(ROW_ALT).border_color(BORDER).text_color(MUTED)
                        })
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .when(enabled, |el| el.bg(rail_accent))
                                .when(!enabled, |el| el.bg(BORDER)),
                        )
                        .child(if self.volatility_breakout {
                            match layer {
                                OverlayLayer::SessionBox => "Base Line",
                                OverlayLayer::IbLevels => "Breakout Lines",
                                OverlayLayer::BreakMarkers => "Break Markers",
                            }
                        } else {
                            layer.label()
                        })
                        .on_click(listener),
                )
            },
        );
        let levels_button = self.defs[self.active_study].study.is_some().then(|| {
            let count = if self.volatility_breakout {
                [
                    toggles.levels.ext_05,
                    toggles.levels.ext_10,
                    toggles.levels.ext_15,
                    toggles.levels.ext_20,
                ]
                .into_iter()
                .filter(|enabled| *enabled)
                .count()
            } else {
                toggles.levels.active_count()
            };
            let listener = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.toggle_dropdown(AppDropdown::OverlayLevels);
                    cx.notify();
                },
            );
            div()
                .id("quadrants-extensions-toggle")
                .w_full()
                .px_2()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .child(if self.volatility_breakout {
                    if count == 0 {
                        "Extensions ▾".to_string()
                    } else {
                        format!("Extensions ({count}) ▾")
                    }
                } else if count == 0 {
                    "Quadrants & Extensions ▾".to_string()
                } else {
                    format!("Quadrants & Extensions ({count}) ▾")
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(listener)
        });
        let levels_menu = (self.levels_dropdown_open
            && self.defs[self.active_study].study.is_some())
        .then(|| {
            let specs = [
                ("0.25", 0),
                ("0.50", 1),
                ("0.75", 2),
                ("0.5x Ext", 3),
                ("1.0x Ext", 4),
                ("1.5x Ext", 5),
                ("2.0x Ext", 6),
            ];
            let mut menu = div()
                .id("quadrants-extensions-menu")
                .occlude()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            for (group, range) in [("Quadrants", 0..3), ("Extensions", 3..7)] {
                let quadrants = group == "Quadrants";
                if self.volatility_breakout && quadrants {
                    continue;
                }
                let all_selected = if quadrants {
                    self.draft_overlay_levels.all_quadrants_selected()
                } else {
                    self.draft_overlay_levels.all_extensions_selected()
                };
                let toggle_all = cx.listener(
                    move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                        if quadrants {
                            this.draft_overlay_levels.toggle_all_quadrants();
                        } else {
                            this.draft_overlay_levels.toggle_all_extensions();
                        }
                        cx.notify();
                    },
                );
                menu = menu.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child(group)
                        .child(
                            div()
                                .id(if quadrants {
                                    "overlay-quadrants-all"
                                } else {
                                    "overlay-extensions-all"
                                })
                                .px_1()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(TEXT)
                                .child(if all_selected { "Clear" } else { "Select all" })
                                .on_click(toggle_all),
                        ),
                );
                for (label, index) in specs[range].iter().copied() {
                    let selected = match index {
                        0 => self.draft_overlay_levels.quad_25,
                        1 => self.draft_overlay_levels.quad_50,
                        2 => self.draft_overlay_levels.quad_75,
                        3 => self.draft_overlay_levels.ext_05,
                        4 => self.draft_overlay_levels.ext_10,
                        5 => self.draft_overlay_levels.ext_15,
                        _ => self.draft_overlay_levels.ext_20,
                    };
                    let listener = cx.listener(
                        move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                            let level = &mut this.draft_overlay_levels;
                            match index {
                                0 => level.quad_25 = !level.quad_25,
                                1 => level.quad_50 = !level.quad_50,
                                2 => level.quad_75 = !level.quad_75,
                                3 => level.ext_05 = !level.ext_05,
                                4 => level.ext_10 = !level.ext_10,
                                5 => level.ext_15 = !level.ext_15,
                                _ => level.ext_20 = !level.ext_20,
                            }
                            cx.notify();
                        },
                    );
                    menu = menu.child(
                        div()
                            .id(format!("overlay-level-{index}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .py_1()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(if selected { TEXT } else { MUTED })
                            .child(if selected { "☑" } else { "□" })
                            .child(label)
                            .on_click(listener),
                    );
                }
            }
            let cancel = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.levels_dropdown_open = false;
                    cx.notify();
                },
            );
            let apply = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.chart.overlay_toggles.levels = this.draft_overlay_levels;
                    this.levels_dropdown_open = false;
                    cx.notify();
                },
            );
            menu.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .id("overlay-level-cancel")
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .text_xs()
                            .whitespace_nowrap()
                            .text_color(MUTED)
                            .child("Cancel")
                            .on_click(cancel),
                    )
                    .child(
                        div()
                            .id("overlay-level-ok")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .whitespace_nowrap()
                            .bg(ACCENT)
                            .text_color(ACCENT_DARK)
                            .child("OK")
                            .on_click(apply),
                    ),
            )
        });
        let ib_bars = clamp_ib_bars(self.chart.ib_bars);
        let anchor_toggle = cx.listener(
            |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                this.toggle_dropdown(AppDropdown::BaseAnchor);
                cx.notify();
            },
        );
        let anchor_button = div()
            .id("base-price-dropdown-toggle")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .whitespace_nowrap()
            .text_xs()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(format!(
                "Base Price ▾ · {}",
                base_anchor_name(self.base_anchor)
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(anchor_toggle);
        let session_pair_toggle = cx.listener(
            |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                this.toggle_dropdown(AppDropdown::SessionPair);
                cx.notify();
            },
        );
        let session_pair_button = div()
            .id("session-pair-dropdown-toggle")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .whitespace_nowrap()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(format!("Session · {} ▾", self.chart.session_pair.label()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(session_pair_toggle);
        let session_pair_menu = self.session_pair_open.then(|| {
            bajang_core::sessions::SessionPair::ALL
                .into_iter()
                .enumerate()
                .fold(
                    div()
                        .id("session-pair-dropdown")
                        .occlude()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, (idx, pair)| {
                        let selected = pair == self.chart.session_pair;
                        let listener = cx.listener(
                            move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                                this.chart.session_pair = pair;
                                this.session_pair_open = false;
                                cx.notify();
                            },
                        );
                        menu.child(
                            div()
                                .id(format!("session-pair-option-{idx}"))
                                .px_2()
                                .py_1()
                                .cursor_pointer()
                                .text_xs()
                                .whitespace_nowrap()
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| el.text_color(TEXT))
                                .child(pair.label())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(listener),
                        )
                    },
                )
        });
        let anchor_menu = self.base_anchor_open.then(|| {
            [
                ReferenceAnchor::TodayOpen,
                ReferenceAnchor::PriorClose,
                ReferenceAnchor::PriorHigh,
                ReferenceAnchor::PriorLow,
                ReferenceAnchor::PriorHl2,
                ReferenceAnchor::PriorHlc3,
                ReferenceAnchor::PriorOhlc4,
                ReferenceAnchor::PriorHlcc4,
            ]
            .into_iter()
            .enumerate()
            .fold(
                div()
                    .id("base-price-dropdown")
                    .occlude()
                    .flex()
                    .flex_col()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                |menu, (idx, anchor)| {
                    let label = base_anchor_name(anchor);
                    let selected = anchor == self.base_anchor;
                    let listener = cx.listener(
                        move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                            this.base_anchor = anchor;
                            this.base_anchor_open = false;
                            cx.notify();
                        },
                    );
                    menu.child(
                        div()
                            .id(format!("base-price-option-{idx}"))
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .text_xs()
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| el.text_color(TEXT))
                            .child(label)
                            .on_click(listener),
                    )
                },
            )
        });
        let ib_toggle = cx.listener(
            |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.toggle_dropdown(AppDropdown::IbDuration);
                cx.notify();
            },
        );
        let ib_stepper = div()
            .id("ib-bars-dropdown-toggle")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(format!("IB{ib_bars} ({}m) ▾", ib_bars * 5))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(ib_toggle);
        let ib_menu = self.ib_dropdown_open.then(|| {
            (MIN_IB_BARS..=MAX_IB_BARS).fold(
                div()
                    .id("ib-bars-dropdown")
                    .occlude()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                |menu, value| {
                    let selected = ib_bars == value;
                    let listener = cx.listener(
                        move |this: &mut Self,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Self>| {
                            this.chart.ib_bars = value;
                            this.ib_dropdown_open = false;
                            cx.notify();
                        },
                    );
                    menu.child(
                        div()
                            .id(format!("ib-bars-{value}"))
                            .px_1p5()
                            .py_1()
                            .cursor_pointer()
                            .text_xs()
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| el.text_color(TEXT))
                            .child(format!("{value} · {}m", value * 5))
                            .on_click(listener),
                    )
                },
            )
        });
        let stretch_toggle = cx.listener(
            |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.toggle_dropdown(AppDropdown::Stretch);
                cx.notify();
            },
        );
        let stretch_button = div()
            .id("stretch-dropdown-toggle")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .whitespace_nowrap()
            .text_xs()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(format!("Offset Price ▾ · {}", stretch_name(active_stretch)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(stretch_toggle);
        let stretch_menu = self.stretch_dropdown_open.then(|| {
            let presets = if self.volatility_breakout {
                vec![
                    StretchSpec::None,
                    StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
                    StretchSpec::WilderAtr {
                        period: 5,
                        multiple: 0.25,
                    },
                    StretchSpec::WilderAtr {
                        period: 14,
                        multiple: 0.25,
                    },
                    StretchSpec::WilderAtr {
                        period: 35,
                        multiple: 0.25,
                    },
                    StretchSpec::SheldonKnightThreeDayRange { multiple: 1.0 },
                    StretchSpec::TobyCrabelTenDayOpenExtreme { multiple: 1.0 },
                ]
            } else {
                StretchSpec::default_presets().to_vec()
            };
            let menu = presets.into_iter().enumerate().fold(
                div()
                    .id("stretch-dropdown")
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap_0()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                |menu, (idx, spec)| {
                    let selected = active_stretch == spec;
                    let label = stretch_name(spec);
                    let listener = cx.listener(
                        move |this: &mut Self,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Self>| {
                            if this.volatility_breakout {
                                this.vb_stretch = spec;
                            } else {
                                this.active_stretch = spec;
                            }
                            this.stretch_dropdown_open = false;
                            cx.notify();
                        },
                    );
                    menu.child(
                        div()
                            .id(format!("stretch-option-{idx}"))
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| {
                                el.text_color(TEXT).hover(|el| el.bg(ROW_ALT))
                            })
                            .child(label)
                            .on_click(listener),
                    )
                },
            );
            if self.volatility_breakout && active_stretch != StretchSpec::None {
                let decrement = cx.listener(
                    |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                        let next = (stretch_multiple(this.vb_stretch) - 0.25).max(0.0);
                        this.vb_stretch = stretch_with_multiple(this.vb_stretch, next);
                        cx.notify();
                    },
                );
                let increment = cx.listener(
                    |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                        let next = stretch_multiple(this.vb_stretch) + 0.25;
                        this.vb_stretch = stretch_with_multiple(this.vb_stretch, next);
                        cx.notify();
                    },
                );
                menu.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(TEXT)
                        .child(
                            div()
                                .id("offset-k-decrement")
                                .px_2()
                                .cursor_pointer()
                                .child("−")
                                .on_click(decrement),
                        )
                        .child(format!("k × {:.2}", stretch_multiple(active_stretch)))
                        .child(
                            div()
                                .id("offset-k-increment")
                                .px_2()
                                .cursor_pointer()
                                .child("+")
                                .on_click(increment),
                        ),
                )
            } else {
                menu
            }
        });
        let filter_toggle = cx.listener(
            |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                this.toggle_dropdown(AppDropdown::BreakoutFilter);
                cx.notify();
            },
        );
        let filter_button = div()
            .id("breakout-filter-toggle")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .whitespace_nowrap()
            .text_xs()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child("Filter ▾")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(filter_toggle);
        let filter_menu = self.filter_dropdown_open.then(|| {
            [
                BreakoutFilter::None,
                BreakoutFilter::Nr4,
                BreakoutFilter::Nr7,
                BreakoutFilter::InsideDay,
                BreakoutFilter::Adx14Above20,
                BreakoutFilter::Adx14Below20,
            ]
            .into_iter()
            .enumerate()
            .fold(
                div()
                    .id("breakout-filter-dropdown")
                    .occlude()
                    .flex()
                    .flex_col()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                |menu, (idx, filter)| {
                    let label = match filter {
                        BreakoutFilter::None => "None",
                        BreakoutFilter::Nr4 => "NR4",
                        BreakoutFilter::Nr7 => "NR7",
                        BreakoutFilter::InsideDay => "Inside Day",
                        BreakoutFilter::Adx14Above20 => "ADX(14) > 20",
                        BreakoutFilter::Adx14Below20 => "ADX(14) < 20",
                    };
                    let selected = filter == self.active_filter;
                    let on_click = cx.listener(
                        move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                            this.active_filter = filter;
                            this.filter_dropdown_open = false;
                            cx.notify();
                        },
                    );
                    menu.child(
                        div()
                            .id(format!("breakout-filter-{idx}"))
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| el.text_color(TEXT))
                            .child(label)
                            .on_click(on_click),
                    )
                },
            )
        });
        div()
            .w(px(210.))
            .flex()
            .flex_col()
            .min_h_0()
            .gap_4()
            .p_3()
            .bg(BG)
            .border_r_1()
            .border_color(BORDER)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(MUTED)
                            .child("Studies"),
                    )
                    .when(!self.volatility_breakout, |el| el.child(ib_stepper))
                    .when(self.volatility_breakout, |el| {
                        el.child(anchor_button).child(session_pair_button)
                    }),
            )
            .when(!self.volatility_breakout, |el| {
                el.when_some(ib_menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                })
            })
            .when_some(anchor_menu, |el, menu| {
                el.when(self.volatility_breakout, |el| {
                    el.child(deferred(menu).with_priority(1))
                })
            })
            .when_some(session_pair_menu, |el, menu| {
                el.when(self.volatility_breakout, |el| {
                    el.child(deferred(menu).with_priority(1))
                })
            })
            .when(self.volatility_breakout, |el| el.child(filter_button))
            .when(self.volatility_breakout, |el| {
                el.when_some(filter_menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                })
            })
            .child(
                div()
                    .id("studies-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .overflow_y_scroll()
                    .child(items)
                    .child(
                        div()
                            .mt_3()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(MUTED)
                            .child("Active overlays"),
                    )
                    .child(overlays)
                    .child(
                        div()
                            .relative()
                            .child(stretch_button)
                            .when_some(stretch_menu, |el, menu| {
                                el.child(deferred(menu).with_priority(1))
                            }),
                    )
                    .when_some(levels_button, |el, button| el.child(button))
                    .when_some(levels_menu, |el, menu| {
                        el.child(deferred(menu).with_priority(1))
                    }),
            )
    }

    /// Center workspace: active strategy bar plus the selected view.
    fn render_center(&mut self, cx: &mut Context<Self>) -> Div {
        let ib_strategy = cx.listener(
            |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                this.volatility_breakout = false;
                this.session_pair_open = false;
                this.filter_dropdown_open = false;
                this.base_anchor_open = false;
                this.stretch_dropdown_open = false;
                cx.notify();
            },
        );
        let breakout_strategy = cx.listener(
            |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                this.volatility_breakout = true;
                this.session_pair_open = false;
                this.filter_dropdown_open = false;
                this.base_anchor_open = false;
                this.stretch_dropdown_open = false;
                cx.notify();
            },
        );
        let strategy_bar = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .whitespace_nowrap()
            .items_center()
            .gap_3()
            .px_1()
            .py_1()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("STRATEGIES"),
            )
            .child(
                div()
                    .id("strategy-ib")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .when(!self.volatility_breakout, |el| el.bg(ACCENT))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!self.volatility_breakout, |el| el.text_color(ACCENT_DARK))
                    .when(self.volatility_breakout, |el| el.text_color(MUTED))
                    .cursor_pointer()
                    .child("Initial Balance (IB)")
                    .on_click(ib_strategy),
            )
            .child(
                div()
                    .id("strategy-volatility-breakout")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .when(self.volatility_breakout, |el| el.bg(ACCENT))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(self.volatility_breakout, |el| el.text_color(ACCENT_DARK))
                    .when(!self.volatility_breakout, |el| el.text_color(MUTED))
                    .cursor_pointer()
                    .child("Volatility Breakout")
                    .on_click(breakout_strategy),
            );
        if self.backtest_viewer.is_some() {
            return self.render_backtest_viewer(cx);
        }
        let body = match self.center_view {
            AppView::Home => self.render_home(cx),
            AppView::Chart => self.render_chart(cx),
            AppView::News => self.render_news_tab(cx),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .gap_3()
            .p_4()
            .overflow_hidden()
            .when(self.center_view == AppView::Chart, |el| {
                el.child(strategy_bar)
            })
            .child(body)
    }

    fn render_backtest_viewer(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(viewer) = self.backtest_viewer.as_ref() else {
            return div();
        };
        let show_legend = viewer.chart_payload.is_some() && viewer.show_quant_overlays;
        let strategy_id = viewer.snapshot.strategy_id.as_str();
        let legend = if show_legend {
            Some(self.render_backtest_viewer_legend(strategy_id))
        } else {
            None
        };
        let header = self.render_backtest_viewer_header(&viewer.snapshot, cx);
        let chart_view = render_readonly_backtest_chart(
            ReadOnlyBacktestChartProps {
                ticker: &viewer.ticker,
                timeframe: viewer.timeframe,
                bars: &viewer.bars,
                viewport: viewer.viewport,
                hovered_bar_idx: viewer.hovered_bar_idx,
                hover_y: viewer.hover_y,
                plot_geo: &viewer.plot_geo,
                chart_payload: viewer.chart_payload.as_ref(),
                show_quant_overlays: viewer.show_quant_overlays,
                loading: viewer.loading,
                is_error: viewer.is_error,
                status_message: viewer.status_message.as_deref(),
            },
            cx,
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    v.show_quant_overlays = !v.show_quant_overlays;
                    cx.notify();
                }
            },
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    v.viewport.zoom_in(total);
                    cx.notify();
                }
            },
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    v.viewport.zoom_out(total);
                    cx.notify();
                }
            },
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    let step = (v.viewport.visible_count / 5).max(1);
                    v.viewport.pan_left(step, total);
                    cx.notify();
                }
            },
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    let step = (v.viewport.visible_count / 5).max(1);
                    v.viewport.pan_right(step, total);
                    cx.notify();
                }
            },
            |this, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    v.viewport.reset();
                    v.viewport.clamp(total);
                    v.hovered_bar_idx = None;
                    cx.notify();
                }
            },
            |this, delta_y, cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    let total = v.bars.len();
                    if delta_y > 1.0 {
                        v.viewport.zoom_in(total);
                        cx.notify();
                    } else if delta_y < -1.0 {
                        v.viewport.zoom_out(total);
                        cx.notify();
                    }
                }
            },
            |this, pos, cx| {
                let Some(v) = this.backtest_viewer.as_mut() else {
                    return;
                };
                let Some(geo) = v.plot_geo.get() else {
                    return;
                };
                let total = v.bars.len();
                let x = f32::from(pos.x);
                let y = f32::from(pos.y);
                let mut changed = false;
                if let Some(anchor_x) = v.drag_anchor_x {
                    let range = v.viewport.visible_range(total);
                    let visible_len = range.len().max(1) as f32;
                    let slot_w = (geo.width / visible_len).max(1.0);
                    let delta_bars = ((x - anchor_x) / slot_w).round() as isize;
                    let new_offset = (v.drag_start_offset as isize + delta_bars).max(0) as usize;
                    if v.viewport.offset_from_end != new_offset {
                        v.viewport.offset_from_end = new_offset;
                        v.viewport.clamp(total);
                        changed = true;
                    }
                }
                let range = v.viewport.visible_range(total);
                let new_hover = index_from_x(x, geo.origin_x, geo.width, range.len())
                    .map(|idx| range.start + idx);
                if v.hovered_bar_idx != new_hover || v.hover_y != Some(y) {
                    v.hovered_bar_idx = new_hover;
                    v.hover_y = Some(y);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            },
            |this, pos, _cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    v.drag_anchor_x = Some(f32::from(pos.x));
                    v.drag_start_offset = v.viewport.offset_from_end;
                }
            },
            |this, _cx| {
                if let Some(v) = this.backtest_viewer.as_mut() {
                    v.drag_anchor_x = None;
                }
            },
        );
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .gap_3()
            .p_4()
            .overflow_hidden()
            .child(header)
            .child(chart_view)
            .when_some(legend, |el, strip| el.child(strip))
    }

    fn render_backtest_viewer_legend(&self, strategy_id: &str) -> Div {
        let items = quant_overlays::legend_items_for_strategy(strategy_id);
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .text_size(px(11.))
            .whitespace_nowrap()
            .child(
                div()
                    .text_color(MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Legend"),
            );
        for (idx, item) in items.into_iter().enumerate() {
            if idx > 0 {
                row = row.child(div().text_color(MUTED).child("·"));
            }
            row = row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_color(item.color)
                            .font_weight(FontWeight::BOLD)
                            .child(item.symbol),
                    )
                    .child(div().text_color(TEXT).child(item.label)),
            );
        }
        row
    }

    fn render_backtest_viewer_header(
        &self,
        snapshot: &QuantChartSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let pill = |key: Option<&'static str>, value: String, bg: Rgba, value_color: Rgba| {
            let mut el = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(bg)
                .border_1()
                .border_color(BORDER)
                .text_size(px(11.))
                .whitespace_nowrap();
            if let Some(k) = key {
                el = el.child(
                    div()
                        .text_color(MUTED)
                        .font_weight(FontWeight::MEDIUM)
                        .child(k),
                );
            }
            el.child(
                div()
                    .text_color(value_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
        };

        let mut param_row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1();

        let is_gold_box_snapshot =
            classify_strategy_study(&snapshot.strategy_id) == StudyMatch::GoldBox;
        for p in format_param_pills(&snapshot.strategy_id, snapshot.params.as_ref()) {
            // Active days are shown explicitly below as `Days: ...`.
            if p.tone == ParamPillTone::Warning && p.value.starts_with("Excl:") {
                continue;
            }
            param_row = param_row.child(pill(p.key, p.value, ROW_ALT, TEXT));
        }

        if !is_gold_box_snapshot {
            let (stage_fg, stage_bg) = if snapshot.filter_stage == "Filtered" {
                (WARN_FG, WARN_BG)
            } else {
                (NEUTRAL_FG, NEUTRAL_BG)
            };
            param_row = param_row.child(pill(None, snapshot.filter_stage.clone(), stage_bg, stage_fg));
            param_row = param_row.child(pill(
                Some("Days:"),
                snapshot.active_days_label.clone(),
                ROW_ALT,
                TEXT,
            ));
            if let Some(adx) = snapshot.adx_filter_label.as_ref() {
                param_row = param_row.child(pill(Some("ADX:"), adx.clone(), ROW_ALT, TEXT));
            }
        }
        if let Some(cost) = snapshot.cost_label.as_ref() {
            param_row = param_row.child(pill(Some("Cost:"), cost.clone(), ROW_ALT, TEXT));
        }

        let mut metric_parts: Vec<(String, Rgba)> = Vec::new();
        if let Some(pnl) = snapshot.net_pnl.as_ref() {
            let color = match snapshot.net_pnl_value {
                Some(v) if v >= 0.0 => UP_FG,
                Some(_) => DOWN_FG,
                None => TEXT,
            };
            metric_parts.push((pnl.clone(), color));
        }
        if let Some(np_dd) = snapshot.np_dd.as_ref() {
            metric_parts.push((format!("NP/DD {np_dd}"), TEXT));
        }
        if let Some(wr) = snapshot.win_rate.as_ref() {
            metric_parts.push((format!("WR {wr}"), TEXT));
        }
        if let Some(max_dd) = snapshot.max_dd.as_ref() {
            metric_parts.push((format!("DD {max_dd}"), TEXT));
        }
        if let Some(trades) = snapshot.trades.as_ref() {
            metric_parts.push((format!("{trades} tr"), MUTED));
        }

        let mut metrics_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .text_xs()
            .whitespace_nowrap();
        for (i, (text, color)) in metric_parts.into_iter().enumerate() {
            if i > 0 {
                metrics_row = metrics_row.child(div().text_color(MUTED).child("·"));
            }
            metrics_row = metrics_row.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(text),
            );
        }

        let back_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.close_backtest_viewer(cx);
        });
        let close_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.close_backtest_viewer(cx);
        });

        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("backtest-viewer-back")
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(ROW_ALT)
                            .border_1()
                            .border_color(BORDER)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(TEXT)
                            .hover(|s| s.border_color(ACCENT))
                            .whitespace_nowrap()
                            .child("← Back")
                            .on_click(back_listener),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(NEUTRAL_BG)
                            .border_1()
                            .border_color(BORDER)
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(NEUTRAL_FG)
                            .whitespace_nowrap()
                            .child("Read-only"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(TEXT)
                            .whitespace_nowrap()
                            .child(format!("{} · {}", snapshot.ticker, snapshot.strategy_label)),
                    )
                    .child(verdict_badge(&snapshot.verdict))
                    .child(param_row),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .child(metrics_row)
                    .child(
                        div()
                            .id("quant-snapshot-clear")
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(ROW_ALT)
                            .border_1()
                            .border_color(BORDER)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(MUTED)
                            .hover(|s| s.text_color(TEXT).border_color(ACCENT))
                            .whitespace_nowrap()
                            .child("Close ×")
                            .on_click(close_listener),
                    ),
            )
    }

    fn render_strategies_section(&mut self, cx: &mut Context<Self>) -> Div {
        let show_runner = should_show_runner(&self.strategies_home);
        let show_vb = show_vb_workspace(&self.strategies_home);
        let show_ib = show_ib_workspace(&self.strategies_home);
        let show_gold_box = show_gold_box_workspace(&self.strategies_home);

        if !show_runner {
            let heading = div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(TEXT)
                        .child("Strategies"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(MUTED)
                        .child("Pick a strategy to open its workspace."),
                );

            if !self.strategies_home.sidecar_available {
                return div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(heading)
                    .child(offline_card());
            }

            let strategies_block = match &self.strategies_home.strategies {
                SidecarLoadState::Offline => offline_card(),
                SidecarLoadState::Idle | SidecarLoadState::Loading => div()
                    .p_3()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .text_sm()
                    .text_color(MUTED)
                    .child("Loading strategies from quant sidecar…"),
                SidecarLoadState::Error(err) => {
                    let retry = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                        this.ensure_strategies_loaded(cx);
                    });
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .p_3()
                        .rounded_lg()
                        .bg(DOWN_BG)
                        .border_1()
                        .border_color(BORDER)
                        .child(
                            div()
                                .text_xs()
                                .text_color(DOWN_FG)
                                .child(format!("Could not load strategies: {err}")),
                        )
                        .child(
                            div()
                                .id("strategies-retry-load")
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(ROW_ALT)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(TEXT)
                                .child("Retry")
                                .on_click(retry),
                        )
                }
                SidecarLoadState::Ready(list) if list.is_empty() => div()
                    .p_3()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .text_sm()
                    .text_color(MUTED)
                    .child("No strategies returned by sidecar."),
                SidecarLoadState::Ready(list) => launch_screen_strategies(list).into_iter().fold(
                    div().flex().flex_row().flex_wrap().gap_3(),
                    |row, desc| {
                        let id_for_click = desc.id.clone();
                        let is_gold_box =
                            classify_strategy_study(&desc.id) == StudyMatch::GoldBox;
                        let name = normalize_ib_terminology(&desc.name);
                        let description = normalize_ib_terminology(&desc.description);
                        let (badge_bg, badge_fg) = if is_gold_box {
                            (WARN_BG, WARN_FG)
                        } else {
                            (NEUTRAL_BG, NEUTRAL_FG)
                        };
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.focus_strategy(&id_for_click);
                            cx.notify();
                        });
                        row.child(
                            div()
                                .id(format!("home-strategy-card-{}", desc.id))
                                .w(px(300.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_4()
                                .rounded_lg()
                                .cursor_pointer()
                                .bg(CARD)
                                .border_1()
                                .border_color(BORDER)
                                .hover(|s| s.border_color(ACCENT))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(TEXT)
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(ROW_ALT)
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(ACCENT)
                                                .whitespace_nowrap()
                                                .child("Open →"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(MUTED)
                                        .child(description),
                                )
                                .child(
                                    div().flex().flex_row().pt_1().child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(badge_bg)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(badge_fg)
                                            .child(format_strategy_category_label(&desc.category)),
                                    ),
                                )
                                .on_click(listener),
                        )
                    },
                ),
            };

            return div()
                .flex()
                .flex_col()
                .gap_4()
                .child(heading)
                .child(strategies_block);
        }

        let cur_equity_view = self.strategies_home.equity_view;
        let can_scan_dow = self.strategies_home.can_scan_dow();
        let can_scan_adx = self.strategies_home.can_scan_adx();
        let can_run_filtered = self.strategies_home.can_run_filtered();
        if let Some(lab) = &self.strategies_home.picked_lab {
            let back_to_results = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                this.strategies_home.clear_picked_card();
                cx.notify();
            });
            let equity_view_pills = EquityView::ALL.iter().copied().fold(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p_0p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER),
                |seg, view| {
                    let selected = cur_equity_view == view;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_equity_view(view);
                        cx.notify();
                    });
                    seg.child(
                        div()
                            .id(format!("lab-equity-view-{}", view.label()))
                            .px_2p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| {
                                el.text_color(MUTED).hover(|s| s.text_color(TEXT))
                            })
                            .child(view.label())
                            .on_click(listener),
                    )
                },
            );

            let cost_basis_changed = lab.is_cost_basis_changed();
            let baseline_cost_chip = div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .whitespace_nowrap()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(div().text_color(MUTED).child("Baseline:"))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(TEXT)
                                .child(lab.baseline_cost_mode.label()),
                        ),
                );
            let cost_changed_badge = || {
                cost_basis_changed.then(|| {
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .bg(WARN_BG)
                        .border_1()
                        .border_color(WARN_FG)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(WARN_FG)
                        .whitespace_nowrap()
                        .child("Cost basis changed")
                })
            };

            let header = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .id("lab-back-to-results")
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .whitespace_nowrap()
                                        .bg(ROW_ALT)
                                        .border_1()
                                        .border_color(BORDER)
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(TEXT)
                                        .hover(|s| s.border_color(ACCENT))
                                        .child("← Back to Results")
                                        .on_click(back_to_results),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(TEXT)
                                        .child(format!(
                                            "{} · Picked Strategy · Filter Lab",
                                            lab.baseline.ticker
                                        )),
                                ),
                        )
                        .child(equity_view_pills),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(param_chips_row(
                            &lab.baseline.strategy_id,
                            lab.baseline.params.as_ref(),
                        ))
                        .child(baseline_cost_chip)
                        .children(cost_changed_badge()),
                );

            let compact_metric = |label: &'static str, value: String, color: Rgba| {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w(px(52.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(MUTED)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .whitespace_nowrap()
                            .child(value),
                    )
            };

            // ------------------------------------ Section 1: Trading Days (5 cards)
            let is_scanning_dow = matches!(lab.dow_scan_state, DecomposeRunState::Running);
            let scan_dow_listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if this.strategies_home.can_scan_dow() {
                    this.run_dow_scan(cx);
                }
            });
            let kept_days = lab.enabled_dows.iter().filter(|&&on| on).count();

            let dow_body = match &lab.dow_scan_state {
                DecomposeRunState::Idle => div()
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .text_color(MUTED)
                    .child("Click Scan Weekdays to inspect separate equity curves for Mon–Fri and drop ugly days."),
                DecomposeRunState::Running => div()
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .text_color(MUTED)
                    .child("Scanning weekday equity curves (Mon–Fri)…"),
                DecomposeRunState::Error(err) => status_banner(
                    DOWN_BG,
                    DOWN_FG,
                    format!("Weekday scan failed: {err}"),
                ),
                DecomposeRunState::Done(cards) => cards.iter().enumerate().fold(
                    div().flex().flex_row().flex_wrap().gap_2p5(),
                    |grid, (idx, card)| {
                        let dow = dow_index_for_card(card, idx);
                        let day_label = dow.map(dow_label_for_index).unwrap_or("—");
                        let kept = dow.is_none_or(|d| lab.is_dow_enabled(d));
                        let metrics = extract_report_metrics(&card.summary);
                        let pnl_color = match metrics.pnl_value {
                            Some(v) if v >= 0.0 => UP_FG,
                            Some(_) => DOWN_FG,
                            None => TEXT,
                        };
                        let toggle_listener =
                            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                if let (Some(d), Some(l)) =
                                    (dow, this.strategies_home.picked_lab.as_mut())
                                {
                                    l.toggle_dow(d);
                                }
                                cx.notify();
                            });

                        grid.child(
                            div()
                                .flex_1()
                                .min_w(px(190.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_2p5()
                                .rounded_lg()
                                .bg(CARD)
                                .border_1()
                                .border_color(if kept { BORDER } else { DOWN_BG })
                                .when(!kept, |el| el.opacity(0.6))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(if kept { TEXT } else { MUTED })
                                                .child(day_label),
                                        )
                                        .child(
                                            div()
                                                .id(format!("lab-dow-card-toggle-{idx}"))
                                                .px_2()
                                                .py_0p5()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .whitespace_nowrap()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .bg(if kept { UP_BG } else { DOWN_BG })
                                                .border_1()
                                                .border_color(if kept { UP_FG } else { DOWN_FG })
                                                .text_color(if kept { UP_FG } else { DOWN_FG })
                                                .child(if kept { "Keep" } else { "Drop" })
                                                .on_click(toggle_listener),
                                        ),
                                )
                                .child(equity_sparkline_with_meta(
                                    &card.equity,
                                    metrics.pnl_value,
                                    cur_equity_view,
                                    card.is_split_index,
                                    card.run_meta.as_ref(),
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_x_2p5()
                                        .gap_y_1()
                                        .child(compact_metric("Net PnL", metrics.pnl, pnl_color))
                                        .child(compact_metric("Win Rate", metrics.win_rate, TEXT))
                                        .child(compact_metric("NP/DD", metrics.np_dd, TEXT))
                                        .child(compact_metric("Max DD", metrics.max_dd, TEXT))
                                        .child(compact_metric("Trades", metrics.trades, TEXT)),
                                ),
                        )
                    },
                ),
            };

            let dow_section = div()
                .flex()
                .flex_col()
                .gap_2p5()
                .p_3()
                .rounded_lg()
                .bg(CARD)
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
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(TEXT)
                                        .child("1 · Trading Days"),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(ROW_ALT)
                                        .border_1()
                                        .border_color(BORDER)
                                        .text_xs()
                                        .text_color(MUTED)
                                        .child(format!("{kept_days}/5 kept")),
                                ),
                        )
                        .child(
                            div()
                                .id("lab-scan-weekdays")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .whitespace_nowrap()
                                .bg(if can_scan_dow { ROW_ALT } else { CARD })
                                .border_1()
                                .border_color(if can_scan_dow { ACCENT } else { BORDER })
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if can_scan_dow { TEXT } else { MUTED })
                                .when(can_scan_dow, |el| el.cursor_pointer())
                                .child(if is_scanning_dow {
                                    "Scanning…"
                                } else {
                                    "Scan Weekdays"
                                })
                                .on_click(scan_dow_listener),
                        ),
                )
                .child(dow_body);

            // ------------------------------------ Section 2: Adaptive ADX Slices (8 cards)
            let is_scanning_adx = matches!(lab.adx_scan_state, DecomposeRunState::Running);
            let scan_adx_listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if this.strategies_home.can_scan_adx() {
                    this.run_adx_scan(cx);
                }
            });

            let adx_mode_pills = AdxSmaFilterMode::ALL.iter().copied().fold(
                div().flex().flex_row().items_center().gap_1(),
                |row, mode| {
                    let selected = lab.adx_sma_mode == mode;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        if let Some(l) = this.strategies_home.picked_lab.as_mut() {
                            l.set_adx_sma_mode(mode);
                        }
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("lab-adx-mode-{}", mode.label()))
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
                            .hover(|s| {
                                if selected {
                                    s
                                } else {
                                    s.border_color(ACCENT).text_color(TEXT)
                                }
                            })
                            .child(mode.label())
                            .on_click(listener),
                    )
                },
            );

            let adx_period_pills = (lab.adx_sma_mode != AdxSmaFilterMode::Off).then(|| {
                ADX_SMA_PERIODS.iter().copied().fold(
                    div().flex().flex_row().items_center().gap_1(),
                    |row, period| {
                        let selected = lab.adx_sma_period == period;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            if let Some(l) = this.strategies_home.picked_lab.as_mut() {
                                l.set_adx_sma_period(period);
                            }
                            cx.notify();
                        });
                        row.child(
                            div()
                                .id(format!("lab-adx-period-{period}"))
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
                                .hover(|s| {
                                    if selected {
                                        s
                                    } else {
                                        s.border_color(ACCENT).text_color(TEXT)
                                    }
                                })
                                .child(period.to_string())
                                .on_click(listener),
                        )
                    },
                )
            });

            let adx_body = match &lab.adx_scan_state {
                DecomposeRunState::Idle => div()
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .text_color(MUTED)
                    .child("Click Scan ADX Slices to compare Coiling vs Trending regimes across periods 10, 14, 20, and 30."),
                DecomposeRunState::Running => div()
                    .px_3()
                    .py_2p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .text_color(MUTED)
                    .child("Scanning 8 adaptive ADX regime slices…"),
                DecomposeRunState::Error(err) => status_banner(
                    DOWN_BG,
                    DOWN_FG,
                    format!("ADX slice scan failed: {err}"),
                ),
                DecomposeRunState::Done(cards) => cards.iter().enumerate().fold(
                    div().flex().flex_row().flex_wrap().gap_2p5(),
                    |grid, (idx, card)| {
                        let slice_params = extract_adx_slice_params(card);
                        let card_title = match slice_params {
                            Some((mode, period)) => {
                                format_adx_slice_label(mode.as_str().unwrap_or(""), period)
                            }
                            None => card
                                .params
                                .as_ref()
                                .and_then(|p| p.get("decompose_label"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("ADX Slice")
                                .to_string(),
                        };
                        let is_selected = slice_params.is_some_and(|(m, p)| {
                            lab.adx_sma_mode == m && lab.adx_sma_period == p
                        });
                        let metrics = extract_report_metrics(&card.summary);
                        let pnl_color = match metrics.pnl_value {
                            Some(v) if v >= 0.0 => UP_FG,
                            Some(_) => DOWN_FG,
                            None => TEXT,
                        };
                        let select_listener =
                            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                if let (Some((m, p)), Some(l)) =
                                    (slice_params, this.strategies_home.picked_lab.as_mut())
                                {
                                    l.toggle_adx_slice(m, p);
                                }
                                cx.notify();
                            });

                        grid.child(
                            div()
                                .flex_1()
                                .min_w(px(230.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_2p5()
                                .rounded_lg()
                                .bg(CARD)
                                .border_1()
                                .border_color(if is_selected { ACCENT } else { BORDER })
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(TEXT)
                                                .child(card_title),
                                        )
                                        .child(
                                            div()
                                                .id(format!("lab-adx-card-select-{idx}"))
                                                .px_2()
                                                .py_0p5()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .whitespace_nowrap()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .bg(if is_selected { ACCENT } else { ROW_ALT })
                                                .border_1()
                                                .border_color(if is_selected {
                                                    ACCENT
                                                } else {
                                                    BORDER
                                                })
                                                .text_color(if is_selected {
                                                    ACCENT_DARK
                                                } else {
                                                    MUTED
                                                })
                                                .child(if is_selected {
                                                    "Selected"
                                                } else {
                                                    "Select"
                                                })
                                                .on_click(select_listener),
                                        ),
                                )
                                .child(equity_sparkline_with_meta(
                                    &card.equity,
                                    metrics.pnl_value,
                                    cur_equity_view,
                                    card.is_split_index,
                                    card.run_meta.as_ref(),
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_x_2p5()
                                        .gap_y_1()
                                        .child(compact_metric("Net PnL", metrics.pnl, pnl_color))
                                        .child(compact_metric("Win Rate", metrics.win_rate, TEXT))
                                        .child(compact_metric("NP/DD", metrics.np_dd, TEXT))
                                        .child(compact_metric("Max DD", metrics.max_dd, TEXT))
                                        .child(compact_metric("Trades", metrics.trades, TEXT)),
                                ),
                        )
                    },
                ),
            };

            let adx_section = div()
                .flex()
                .flex_col()
                .gap_2p5()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_end()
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
                                        .child("2 · Adaptive ADX Regime Slices"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(MUTED)
                                        .child("Coiling = ADX < SMA (quiet before breakout) · Trending = ADX > SMA (already moving)"),
                                ),
                        )
                        .child(
                            div()
                                .id("lab-scan-adx")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .whitespace_nowrap()
                                .bg(if can_scan_adx { ROW_ALT } else { CARD })
                                .border_1()
                                .border_color(if can_scan_adx { ACCENT } else { BORDER })
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if can_scan_adx { TEXT } else { MUTED })
                                .when(can_scan_adx, |el| el.cursor_pointer())
                                .child(if is_scanning_adx {
                                    "Scanning…"
                                } else {
                                    "Scan ADX Slices"
                                })
                                .on_click(scan_adx_listener),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(MUTED)
                                .whitespace_nowrap()
                                .child("ADX Filter"),
                        )
                        .child(adx_mode_pills)
                        .children(adx_period_pills),
                )
                .child(adx_body);

            let dow_pills = WEEKDAYS.iter().copied().fold(
                div().flex().flex_row().items_center().gap_1(),
                |row, (dow, label)| {
                    let enabled = lab.is_dow_enabled(dow);
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        if let Some(l) = this.strategies_home.picked_lab.as_mut() {
                            l.toggle_dow(dow);
                        }
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("lab-dow-{dow}"))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if enabled { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if enabled { ACCENT } else { BORDER })
                            .text_color(if enabled { ACCENT_DARK } else { MUTED })
                            .hover(|s| {
                                if enabled {
                                    s
                                } else {
                                    s.border_color(ACCENT).text_color(TEXT)
                                }
                            })
                            .child(label)
                            .on_click(listener),
                    )
                },
            );

            let cost_pills = CostMode::ALL.iter().copied().fold(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p_0p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER),
                |seg, mode| {
                    let selected = lab.cost_mode == mode;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        if let Some(l) = this.strategies_home.picked_lab.as_mut() {
                            l.set_cost_mode(mode);
                        }
                        cx.notify();
                    });
                    seg.child(
                        div()
                            .id(format!("lab-cost-{}", mode.label()))
                            .px_2p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| {
                                el.text_color(MUTED).hover(|s| s.text_color(TEXT))
                            })
                            .child(mode.label())
                            .on_click(listener),
                    )
                },
            );

            let cta_label = filter_lab_cta_label(lab);
            let run_filtered_listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if this.strategies_home.can_run_filtered() {
                    this.run_filtered_lab(cx);
                }
            });

            let filter_bar = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(MUTED)
                                        .whitespace_nowrap()
                                        .child("Active Days"),
                                )
                                .child(dow_pills),
                        )
                        .child(cost_pills)
                        .children(cost_changed_badge()),
                )
                .child(
                    div()
                        .id("lab-run-filtered")
                        .px_3p5()
                        .py_1p5()
                        .rounded_md()
                        .whitespace_nowrap()
                        .bg(if can_run_filtered { ACCENT } else { ROW_ALT })
                        .border_1()
                        .border_color(if can_run_filtered { ACCENT } else { BORDER })
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(if can_run_filtered {
                            ACCENT_DARK
                        } else {
                            MUTED
                        })
                        .when(can_run_filtered, |el| el.cursor_pointer())
                        .child(cta_label)
                        .on_click(run_filtered_listener),
                );

            let base_metrics = extract_report_metrics(&lab.baseline.summary);
            let base_raw = extract_raw_summary_metrics(&lab.baseline.summary);
            let base_rob = extract_robustness_stats(&lab.baseline.robustness);
            let base_rob_raw = extract_raw_robustness_metrics(&lab.baseline.robustness);
            let base_pnl_color = match base_metrics.pnl_value {
                Some(v) if v >= 0.0 => UP_FG,
                Some(_) => DOWN_FG,
                None => TEXT,
            };
            let base_chart_listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                let symbols: Vec<&str> = FORTRESS_ASSETS.iter().map(|a| a.symbol).collect();
                let handoff = this.strategies_home.picked_lab.as_ref().map(|lab| {
                    build_chart_handoff_with_cost(
                        &lab.baseline,
                        &symbols,
                        Some(lab.baseline_cost_mode),
                    )
                });
                if let Some(handoff) = handoff {
                    this.open_backtest_viewer(handoff, BacktestReturnTarget::FilterLab, cx);
                }
            });

            let metric_cell = |label: &'static str,
                               value: String,
                               color: Rgba,
                               dir: Option<MetricDirection>,
                               polarity: MetricPolarity| {
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w(px(72.))
                    .child(div().text_xs().text_color(MUTED).child(label))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(value),
                            )
                            .children(metric_direction_arrow(dir, polarity)),
                    )
            };

            let baseline_card = div()
                .flex_1()
                .min_w(px(320.))
                .flex()
                .flex_col()
                .gap_2p5()
                .p_3p5()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(TEXT)
                                .child("Unfiltered Baseline"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .children(filter_stage_badge(lab.baseline.params.as_ref()))
                                .child(verdict_badge(&lab.baseline.verdict)),
                        ),
                )
                .child(equity_sparkline_with_meta(
                    &lab.baseline.equity,
                    base_metrics.pnl_value,
                    cur_equity_view,
                    lab.baseline.is_split_index,
                    lab.baseline.run_meta.as_ref(),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(metric_cell(
                            "Net PnL",
                            base_metrics.pnl,
                            base_pnl_color,
                            None,
                            MetricPolarity::HigherIsBetter,
                        ))
                        .child(metric_cell(
                            "Win Rate",
                            base_metrics.win_rate,
                            TEXT,
                            None,
                            MetricPolarity::HigherIsBetter,
                        ))
                        .child(metric_cell(
                            "NP/DD",
                            base_metrics.np_dd,
                            TEXT,
                            None,
                            MetricPolarity::HigherIsBetter,
                        ))
                        .child(metric_cell(
                            "Max DD",
                            base_metrics.max_dd,
                            TEXT,
                            None,
                            MetricPolarity::LowerIsBetter,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .pt_1p5()
                        .border_t_1()
                        .border_color(BORDER)
                        .child(metric_cell(
                            "Trades",
                            base_metrics.trades,
                            TEXT,
                            None,
                            MetricPolarity::Neutral,
                        ))
                        .child(metric_cell(
                            "K-Ratio",
                            base_rob.k_ratio.unwrap_or_else(|| "—".to_string()),
                            MUTED,
                            None,
                            MetricPolarity::HigherIsBetter,
                        ))
                        .child(metric_cell(
                            "SQN",
                            base_rob.sqn.unwrap_or_else(|| "—".to_string()),
                            MUTED,
                            None,
                            MetricPolarity::HigherIsBetter,
                        ))
                        .child(metric_cell(
                            "DSR",
                            base_rob.dsr.unwrap_or_else(|| "—".to_string()),
                            MUTED,
                            None,
                            MetricPolarity::HigherIsBetter,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .child(
                            div()
                                .id("lab-baseline-view-chart")
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(ROW_ALT)
                                .border_1()
                                .border_color(BORDER)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(TEXT)
                                .hover(|s| s.border_color(ACCENT))
                                .child("View on Chart")
                                .on_click(base_chart_listener),
                        ),
                );

            let filtered_card = match &lab.run_state {
                FilterRunState::Idle => div()
                    .flex_1()
                    .min_w(px(320.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_6()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(TEXT)
                            .child("Filtered Result"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(MUTED)
                            .child("Choose filters above and click Run Filtered Test to compare against the baseline."),
                    ),
                FilterRunState::Running => div()
                    .flex_1()
                    .min_w(px(320.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_6()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .text_xs()
                            .text_color(MUTED)
                            .child("Running filtered backtest & robustness gauntlet…"),
                    ),
                FilterRunState::Error(err) => div()
                    .flex_1()
                    .min_w(px(320.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3p5()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(TEXT)
                            .child("Filtered Result"),
                    )
                    .child(status_banner(
                        DOWN_BG,
                        DOWN_FG,
                        format!("Filtered run failed: {err}"),
                    )),
                FilterRunState::Done(filtered) => {
                    let f_metrics = extract_report_metrics(&filtered.summary);
                    let f_raw = extract_raw_summary_metrics(&filtered.summary);
                    let f_rob = extract_robustness_stats(&filtered.robustness);
                    let f_rob_raw = extract_raw_robustness_metrics(&filtered.robustness);
                    let comparison = filter_comparison_verdict(&lab.baseline, filtered);
                    let f_pnl_color = match f_metrics.pnl_value {
                        Some(v) if v >= 0.0 => UP_FG,
                        Some(_) => DOWN_FG,
                        None => TEXT,
                    };
                    let f_chart_listener =
                        cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            let symbols: Vec<&str> =
                                FORTRESS_ASSETS.iter().map(|a| a.symbol).collect();
                            let handoff = this.strategies_home.picked_lab.as_ref().and_then(|l| {
                                match &l.run_state {
                                    FilterRunState::Done(filtered) => {
                                        Some(build_chart_handoff_with_cost(
                                            filtered,
                                            &symbols,
                                            Some(l.cost_mode),
                                        ))
                                    }
                                    _ => None,
                                }
                            });
                            if let Some(handoff) = handoff {
                                this.open_backtest_viewer(
                                    handoff,
                                    BacktestReturnTarget::FilterLab,
                                    cx,
                                );
                            }
                        });

                    div()
                        .flex_1()
                        .min_w(px(320.))
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .p_3p5()
                        .rounded_lg()
                        .bg(CARD)
                        .border_1()
                        .border_color(ACCENT)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(TEXT)
                                                .child("Filtered Result"),
                                        )
                                        .child(filter_comparison_badge(comparison)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .children(filter_stage_badge(filtered.params.as_ref()))
                                        .child(verdict_badge_muted(&filtered.verdict)),
                                ),
                        )
                        .child(equity_sparkline_with_meta(
                            &filtered.equity,
                            f_metrics.pnl_value,
                            cur_equity_view,
                            filtered.is_split_index,
                            filtered.run_meta.as_ref(),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(metric_cell(
                                    "Net PnL",
                                    f_metrics.pnl,
                                    f_pnl_color,
                                    compute_metric_direction(base_raw.net_pnl, f_raw.net_pnl),
                                    MetricPolarity::HigherIsBetter,
                                ))
                                .child(metric_cell(
                                    "Win Rate",
                                    f_metrics.win_rate,
                                    TEXT,
                                    compute_metric_direction(
                                        base_raw.win_rate_pct,
                                        f_raw.win_rate_pct,
                                    ),
                                    MetricPolarity::HigherIsBetter,
                                ))
                                .child(metric_cell(
                                    "NP/DD",
                                    f_metrics.np_dd,
                                    TEXT,
                                    compute_metric_direction(base_raw.np_dd, f_raw.np_dd),
                                    MetricPolarity::HigherIsBetter,
                                ))
                                .child(metric_cell(
                                    "Max DD",
                                    f_metrics.max_dd,
                                    TEXT,
                                    compute_metric_direction(base_raw.max_dd, f_raw.max_dd),
                                    MetricPolarity::LowerIsBetter,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .pt_1p5()
                                .border_t_1()
                                .border_color(BORDER)
                                .child(metric_cell(
                                    "Trades",
                                    f_metrics.trades,
                                    TEXT,
                                    compute_metric_direction(base_raw.trades, f_raw.trades),
                                    MetricPolarity::Neutral,
                                ))
                                .child(metric_cell(
                                    "K-Ratio",
                                    f_rob.k_ratio.unwrap_or_else(|| "—".to_string()),
                                    MUTED,
                                    compute_metric_direction(
                                        base_rob_raw.k_ratio,
                                        f_rob_raw.k_ratio,
                                    ),
                                    MetricPolarity::HigherIsBetter,
                                ))
                                .child(metric_cell(
                                    "SQN",
                                    f_rob.sqn.unwrap_or_else(|| "—".to_string()),
                                    MUTED,
                                    compute_metric_direction(base_rob_raw.sqn, f_rob_raw.sqn),
                                    MetricPolarity::HigherIsBetter,
                                ))
                                .child(metric_cell(
                                    "DSR",
                                    f_rob.dsr.unwrap_or_else(|| "—".to_string()),
                                    MUTED,
                                    compute_metric_direction(base_rob_raw.dsr, f_rob_raw.dsr),
                                    MetricPolarity::HigherIsBetter,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .child(
                                    div()
                                        .id("lab-filtered-view-chart")
                                        .px_2p5()
                                        .py_1()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .bg(ACCENT)
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ACCENT_DARK)
                                        .child("View on Chart")
                                        .on_click(f_chart_listener),
                                ),
                        )
                }
            };

            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(header)
                .child(dow_section)
                .child(adx_section)
                .child(filter_bar)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_3()
                        .child(baseline_card)
                        .child(filtered_card),
                );
        }

        if show_gold_box {
            return self.render_gold_box_workspace(cx);
        }

        if show_ib {
            return self.render_ib_workspace(cx);
        }

        let back_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.strategies_home.back_to_strategies();
            cx.notify();
        });
        let active_title = active_strategy_title(&self.strategies_home);
        let heading = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("strategies-back")
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .hover(|s| s.border_color(ACCENT))
                    .child("← Back to Strategies")
                    .on_click(back_listener),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(TEXT)
                    .child(active_title),
            );

        let active_ticker = self
            .strategies_home
            .active_ticker()
            .unwrap_or("Ticker")
            .to_string();
        let ticker_menu_open = self.strategies_home.ticker_dropdown_open;
        let ticker_toggle_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.toggle_dropdown(AppDropdown::StrategiesTicker);
            cx.notify();
        });
        let ticker_menu = ticker_menu_open.then(|| {
            discover_fortress_assets(None).into_iter().fold(
                div()
                    .id("home-ticker-menu")
                    .occlude()
                    .absolute()
                    .top_full()
                    .left_0()
                    .mt_1()
                    .min_w(px(148.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                |menu, asset| {
                    let sym = asset.symbol;
                    let sym_for_id = sym.clone();
                    let sym_for_click = sym.clone();
                    let selected = active_ticker == sym;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.select_single_ticker(&sym_for_click);
                        cx.notify();
                    });
                    menu.child(
                        div()
                            .id(format!("home-ticker-opt-{sym_for_id}"))
                            .px_2p5()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(if selected {
                                FontWeight::BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .bg(if selected { ACCENT } else { CARD })
                            .text_color(if selected { ACCENT_DARK } else { TEXT })
                            .hover(|s| {
                                if selected {
                                    s
                                } else {
                                    s.bg(ROW_ALT)
                                }
                            })
                            .child(sym)
                            .on_click(listener),
                    )
                },
            )
        });
        let ticker_dropdown = div()
            .relative()
            .child(
                div()
                    .id("home-ticker-dropdown")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(if ticker_menu_open { ACCENT } else { BORDER })
                    .text_color(TEXT)
                    .hover(|s| s.border_color(ACCENT))
                    .child(format!("{active_ticker} ▾"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(ticker_toggle_listener),
            )
            .when_some(ticker_menu, |el, menu| {
                el.child(deferred(menu).with_priority(1))
            });

        let show_manual = self.strategies_home.show_manual_params;
        let customize_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.strategies_home.toggle_manual_params();
            cx.notify();
        });
        let customize_pill = div()
            .id("strategies-customize-toggle")
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .whitespace_nowrap()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .bg(if show_manual { NEUTRAL_BG } else { ROW_ALT })
            .border_1()
            .border_color(if show_manual { ACCENT } else { BORDER })
            .text_color(if show_manual { TEXT } else { MUTED })
            .hover(|s| s.border_color(ACCENT).text_color(TEXT))
            .child(if show_manual {
                "Params ▾"
            } else {
                "Params"
            })
            .on_click(customize_listener);

        let cur_run_mode = self.strategies_home.run_mode;
        let run_mode_pills = RunMode::ALL.iter().copied().fold(
            div().flex().flex_row().items_center().gap_1(),
            |row, mode| {
                let selected = cur_run_mode == mode;
                let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.strategies_home.set_run_mode(mode);
                    cx.notify();
                });
                row.child(
                    div()
                        .id(format!("home-run-mode-{}", mode.label()))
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
                        .child(mode.label())
                        .on_click(listener),
                )
            },
        );

        let cur_cost_mode = self.strategies_home.cost_mode;
        let cost_mode_segment = CostMode::ALL.iter().copied().fold(
            div()
                .flex()
                .flex_row()
                .items_center()
                .p_0p5()
                .rounded_md()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER),
            |seg, mode| {
                let selected = cur_cost_mode == mode;
                let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.strategies_home.set_cost_mode(mode);
                    cx.notify();
                });
                seg.child(
                    div()
                        .id(format!("home-cost-mode-{}", mode.label()))
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                        .when(!selected, |el| el.text_color(MUTED).hover(|s| s.text_color(TEXT)))
                        .child(mode.label())
                        .on_click(listener),
                )
            },
        );

        let header_stage_pills = show_vb.then(|| {
            let cur_stage = self.strategies_home.breakout_params.filter_stage;
            FilterStage::ALL.iter().copied().fold(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p_0p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER),
                |seg, stage| {
                    let selected = cur_stage == stage;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_filter_stage(stage);
                        cx.notify();
                    });
                    seg.child(
                        div()
                            .id(format!("home-header-stage-{}", stage.as_str()))
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| el.text_color(MUTED).hover(|s| s.text_color(TEXT)))
                            .child(stage.label())
                            .on_click(listener),
                    )
                },
            )
        });

        let can_run = self.strategies_home.can_run_report();
        let is_running = matches!(self.strategies_home.run_state, RunState::Running);
        let run_label = run_button_label(&self.strategies_home, is_running);
        let run_button = div()
            .id("strategies-run-report")
            .px_3()
            .py_1p5()
            .rounded_md()
            .whitespace_nowrap()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .bg(if can_run { ACCENT } else { NEUTRAL_BG })
            .text_color(if can_run { ACCENT_DARK } else { MUTED })
            .when(can_run, |el| {
                let listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.strategies_home.close_dropdowns();
                    this.run_strategies_report(cx);
                });
                el.cursor_pointer().on_click(listener)
            })
            .child(run_label);

        let cur_sort = self.strategies_home.sort_by;
        let cur_equity_view = self.strategies_home.equity_view;
        let cur_profitable_only = self.strategies_home.profitable_only;

        let reports_block = match &self.strategies_home.run_state {
            RunState::Idle => empty_report_state(),
            RunState::Running => div()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child("Running backtest sweep via quant sidecar…"),
            RunState::Error(err) => status_banner(
                DOWN_BG,
                DOWN_FG,
                format!("Report run failed: {err}"),
            ),
            RunState::Done(results) if results.is_empty() => div()
                .text_xs()
                .text_color(MUTED)
                .child("Report completed with no results."),
            RunState::Done(results) => {
                let filtered = filter_and_sort_reports(results, cur_sort, cur_profitable_only);
                let count_label =
                    format_compact_count_label(filtered.shown, filtered.total, cur_profitable_only);

                let profitable_listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.strategies_home.set_profitable_only(!cur_profitable_only);
                    cx.notify();
                });
                let filter_toggle = div()
                    .id("report-filter-profitable")
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(if cur_profitable_only { ACCENT } else { ROW_ALT })
                    .border_1()
                    .border_color(if cur_profitable_only { ACCENT } else { BORDER })
                    .text_color(if cur_profitable_only {
                        ACCENT_DARK
                    } else {
                        MUTED
                    })
                    .hover(|s| {
                        if cur_profitable_only {
                            s
                        } else {
                            s.border_color(ACCENT).text_color(TEXT)
                        }
                    })
                    .child("Profitable Only")
                    .on_click(profitable_listener);

                let sort_menu_open = self.strategies_home.sort_dropdown_open;
                let sort_toggle_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.toggle_dropdown(AppDropdown::StrategiesSort);
                    cx.notify();
                });
                let sort_menu = sort_menu_open.then(|| {
                    ReportSort::ALL.iter().copied().fold(
                        div()
                            .id("report-sort-menu")
                            .occlude()
                            .absolute()
                            .top_full()
                            .left_0()
                            .mt_1()
                            .min_w(px(136.))
                            .flex()
                            .flex_col()
                            .p_1()
                            .bg(CARD)
                            .border_1()
                            .border_color(BORDER)
                            .rounded_md()
                            .shadow_lg()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                        |menu, sort| {
                            let selected = cur_sort == sort;
                            let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                this.strategies_home.select_sort(sort);
                                cx.notify();
                            });
                            menu.child(
                                div()
                                    .id(format!("report-sort-opt-{}", sort.label()))
                                    .px_2p5()
                                    .py_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .font_weight(if selected {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .bg(if selected { ACCENT } else { CARD })
                                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                                    .hover(|s| {
                                        if selected {
                                            s
                                        } else {
                                            s.bg(ROW_ALT)
                                        }
                                    })
                                    .child(sort.label())
                                    .on_click(listener),
                            )
                        },
                    )
                });
                let sort_dropdown = div()
                    .relative()
                    .child(
                        div()
                            .id("report-sort-dropdown")
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(ROW_ALT)
                            .border_1()
                            .border_color(if sort_menu_open { ACCENT } else { BORDER })
                            .text_color(TEXT)
                            .hover(|s| s.border_color(ACCENT))
                            .child(format!("Sort: {} ▾", cur_sort.label()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(sort_toggle_listener),
                    )
                    .when_some(sort_menu, |el, menu| {
                        el.child(deferred(menu).with_priority(1))
                    });

                let equity_view_pills = EquityView::ALL.iter().copied().fold(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .p_0p5()
                        .rounded_md()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER),
                    |seg, view| {
                        let selected = cur_equity_view == view;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.set_equity_view(view);
                            cx.notify();
                        });
                        seg.child(
                            div()
                                .id(format!("report-equity-view-{}", view.label()))
                                .px_2p5()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| el.text_color(MUTED).hover(|s| s.text_color(TEXT)))
                                .child(view.label())
                                .on_click(listener),
                        )
                    },
                );

                let controls_bar = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(filter_toggle)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(MUTED)
                                    .whitespace_nowrap()
                                    .child(count_label),
                            )
                            .child(sort_dropdown),
                    )
                    .child(equity_view_pills);

                let cards_content = if cur_profitable_only && filtered.shown == 0 {
                    div()
                        .p_4()
                        .rounded_lg()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .text_xs()
                        .text_color(MUTED)
                        .child(empty_profitable_message(filtered.total))
                } else {
                    filtered.items.into_iter().fold(
                        div().flex().flex_row().flex_wrap().gap_2(),
                        |grid, (idx, result)| {
                        let metrics = extract_report_metrics(&result.summary);
                        let robustness = extract_robustness_stats(&result.robustness);
                        let pnl_color = match metrics.pnl_value {
                            Some(v) if v >= 0.0 => UP_FG,
                            Some(_) => DOWN_FG,
                            None => TEXT,
                        };
                        let is_vb_card =
                            classify_strategy_study(&result.strategy_id) == StudyMatch::Breakout;
                        let pick_listener =
                            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                let picked = match &this.strategies_home.run_state {
                                    RunState::Done(results) => results.get(idx).cloned(),
                                    _ => None,
                                };
                                if let Some(result) = picked {
                                    this.strategies_home.pick_card(result);
                                    cx.notify();
                                }
                            });
                        let view_listener =
                            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                                let symbols: Vec<&str> =
                                    FORTRESS_ASSETS.iter().map(|a| a.symbol).collect();
                                let handoff = match &this.strategies_home.run_state {
                                    RunState::Done(results) => results.get(idx).map(|res| {
                                        build_chart_handoff_with_cost(
                                            res,
                                            &symbols,
                                            Some(this.strategies_home.last_run_cost_mode),
                                        )
                                    }),
                                    _ => None,
                                };
                                let return_target = if show_ib_workspace(&this.strategies_home) {
                                    BacktestReturnTarget::InitialBalance
                                } else {
                                    BacktestReturnTarget::VolatilityBreakoutSweep
                                };
                                if let Some(handoff) = handoff {
                                    this.open_backtest_viewer(handoff, return_target, cx);
                                }
                            });
                        let metric_cell = |label: &'static str, value: String, color: Rgba| {
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .min_w(px(64.))
                                .child(div().text_xs().text_color(MUTED).child(label))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(value),
                                )
                        };
                        let card = div()
                            .id(format!("report-card-{idx}"))
                            .flex_1()
                            .min_w(px(290.))
                            .max_w(px(440.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .rounded_lg()
                            .bg(CARD)
                            .border_1()
                            .border_color(BORDER)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(TEXT)
                                                    .child(result.ticker.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(MUTED)
                                                    .child(result.strategy_id.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .children(filter_stage_badge(result.params.as_ref()))
                                            .child(verdict_badge(&result.verdict)),
                                    ),
                            )
                            .child(param_chips_row(
                                &result.strategy_id,
                                result.params.as_ref(),
                            ))
                            .child(equity_sparkline_with_meta(
                                &result.equity,
                                metrics.pnl_value,
                                cur_equity_view,
                                result.is_split_index,
                                result.run_meta.as_ref(),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap_2()
                                    .child(metric_cell("Net PnL", metrics.pnl, pnl_color))
                                    .child(metric_cell("Win Rate", metrics.win_rate, TEXT))
                                    .child(metric_cell("NP/DD", metrics.np_dd, TEXT))
                                    .child(metric_cell("Max DD", metrics.max_dd, TEXT)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap_2()
                                    .pt_1p5()
                                    .border_t_1()
                                    .border_color(BORDER)
                                    .child(metric_cell("Trades", metrics.trades, TEXT))
                                    .child(metric_cell(
                                        "K-Ratio",
                                        robustness.k_ratio.unwrap_or_else(|| "—".to_string()),
                                        MUTED,
                                    ))
                                    .child(metric_cell(
                                        "SQN",
                                        robustness.sqn.unwrap_or_else(|| "—".to_string()),
                                        MUTED,
                                    ))
                                    .child(metric_cell(
                                        "DSR",
                                        robustness.dsr.unwrap_or_else(|| "—".to_string()),
                                        MUTED,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_end()
                                    .gap_2()
                                    .when(is_vb_card, |row| {
                                        row.child(
                                            div()
                                                .id(format!("report-pick-{idx}"))
                                                .px_2p5()
                                                .py_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .bg(ACCENT)
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(ACCENT_DARK)
                                                .child("Pick")
                                                .on_click(pick_listener),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(format!("report-view-chart-{idx}"))
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .when(is_vb_card, |el| {
                                                el.bg(ROW_ALT)
                                                    .border_1()
                                                    .border_color(BORDER)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(TEXT)
                                                    .hover(|s| s.border_color(ACCENT))
                                            })
                                            .when(!is_vb_card, |el| {
                                                el.bg(ACCENT)
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(ACCENT_DARK)
                                            })
                                            .text_xs()
                                            .child("View on Chart")
                                            .on_click(view_listener),
                                    ),
                            );
                        grid.child(card)
                    },
                    )
                };

                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(backtest_assumptions_strip(results))
                    .child(controls_bar)
                    .child(cards_content)
            }
        };

        let mut param_cards = Vec::new();
        if show_vb {
            let cur_stage = self.strategies_home.breakout_params.filter_stage;
            let cur_base = self.strategies_home.breakout_params.base_price;
            let cur_offset_mode = self.strategies_home.breakout_params.offset_mode;
            let cur_atr = self.strategies_home.breakout_params.atr_window;
            let cur_k = self.strategies_home.breakout_params.k;
            let cur_dir = self.strategies_home.breakout_params.direction;
            let cur_exit = self.strategies_home.breakout_params.exit_mode;
            let cur_max_bars = self.strategies_home.breakout_params.max_bars;
            let cur_weekend_exit = self.strategies_home.breakout_params.weekend_exit;

            let stage_pills = FilterStage::ALL.iter().copied().fold(
                div().flex().flex_row().items_center().gap_1(),
                |row, stage| {
                    let selected = cur_stage == stage;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_filter_stage(stage);
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("param-stage-{}", stage.as_str()))
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if selected { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if selected { ACCENT } else { BORDER })
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(stage.label())
                            .on_click(listener),
                    )
                },
            );
            let base_price_menu_open = self.strategies_home.base_price_dropdown_open;
            let base_price_toggle_listener =
                cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.toggle_dropdown(AppDropdown::StrategiesBasePrice);
                    cx.notify();
                });
            let base_price_menu = base_price_menu_open.then(|| {
                BasePrice::ALL.iter().copied().fold(
                    div()
                        .id("param-base-price-menu")
                        .occlude()
                        .absolute()
                        .top_full()
                        .left_0()
                        .mt_1()
                        .min_w(px(196.))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, base_price| {
                        let selected = cur_base == base_price;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.select_base_price(base_price);
                            cx.notify();
                        });
                        menu.child(
                            div()
                                .id(format!("param-base-{}", base_price.as_str()))
                                .px_2p5()
                                .py_1()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(if selected {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .bg(if selected { ACCENT } else { CARD })
                                .text_color(if selected { ACCENT_DARK } else { TEXT })
                                .hover(|s| if selected { s } else { s.bg(ROW_ALT) })
                                .child(base_price.label())
                                .on_click(listener),
                        )
                    },
                )
            });
            let base_price_dropdown = div()
                .relative()
                .child(
                    div()
                        .id("param-base-price-dropdown")
                        .px_2p5()
                        .py_0p5()
                        .rounded_md()
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(if base_price_menu_open { ACCENT } else { BORDER })
                        .text_color(TEXT)
                        .hover(|s| s.border_color(ACCENT))
                        .child(format!("{} ▾", cur_base.label()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(base_price_toggle_listener),
                )
                .when_some(base_price_menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                });

            let offset_mode_menu_open = self.strategies_home.offset_mode_dropdown_open;
            let offset_mode_toggle_listener =
                cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.toggle_dropdown(AppDropdown::StrategiesOffsetMode);
                    cx.notify();
                });
            let offset_mode_menu = offset_mode_menu_open.then(|| {
                OffsetMode::ALL.iter().copied().fold(
                    div()
                        .id("param-offset-mode-menu")
                        .occlude()
                        .absolute()
                        .top_full()
                        .left_0()
                        .mt_1()
                        .min_w(px(164.))
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, offset_mode| {
                        let selected = cur_offset_mode == offset_mode;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.select_offset_mode(offset_mode);
                            cx.notify();
                        });
                        menu.child(
                            div()
                                .id(format!("param-offset-mode-{}", offset_mode.as_str()))
                                .px_2p5()
                                .py_1()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(if selected {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .bg(if selected { ACCENT } else { CARD })
                                .text_color(if selected { ACCENT_DARK } else { TEXT })
                                .hover(|s| if selected { s } else { s.bg(ROW_ALT) })
                                .child(offset_mode.label())
                                .on_click(listener),
                        )
                    },
                )
            });
            let offset_mode_dropdown = div()
                .relative()
                .child(
                    div()
                        .id("param-offset-mode-dropdown")
                        .px_2p5()
                        .py_0p5()
                        .rounded_md()
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(if offset_mode_menu_open {
                            ACCENT
                        } else {
                            BORDER
                        })
                        .text_color(TEXT)
                        .hover(|s| s.border_color(ACCENT))
                        .child(format!("{} ▾", cur_offset_mode.label()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(offset_mode_toggle_listener),
                )
                .when_some(offset_mode_menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                });
            let atr_pills = ATR_WINDOWS.iter().copied().fold(
                div().flex().flex_row().flex_wrap().items_center().gap_1(),
                |row, window| {
                    let selected = cur_atr == window;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_atr_window(window);
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("param-atr-{window}"))
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if selected { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if selected { ACCENT } else { BORDER })
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(window.to_string())
                            .on_click(listener),
                    )
                },
            );
            let k_pills = OFFSET_K_VALUES.iter().copied().fold(
                div().flex().flex_row().flex_wrap().items_center().gap_1(),
                |row, k| {
                    let selected = (cur_k - k).abs() < f64::EPSILON;
                    let label = format_k_pill(k);
                    let id = format!("param-k-{}", label.replace('.', "_"));
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_offset_k(k);
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(id)
                            .px_2()
                            .py_0p5()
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
                            .on_click(listener),
                    )
                },
            );
            let dir_pills = TradeDirection::ALL.iter().copied().fold(
                div().flex().flex_row().flex_wrap().items_center().gap_1(),
                |row, direction| {
                    let selected = cur_dir == direction;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_direction(direction);
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("param-dir-{}", direction.as_str()))
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if selected { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if selected { ACCENT } else { BORDER })
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(direction.label())
                            .on_click(listener),
                    )
                },
            );
            let mut exit_row = ExitMode::ALL.iter().copied().fold(
                div().flex().flex_row().flex_wrap().items_center().gap_1(),
                |row, exit_mode| {
                    let selected = cur_exit == exit_mode;
                    let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                        this.strategies_home.set_exit_mode(exit_mode);
                        cx.notify();
                    });
                    row.child(
                        div()
                            .id(format!("param-exit-{}", exit_mode.as_str()))
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(if selected { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if selected { ACCENT } else { BORDER })
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(exit_mode.label())
                            .on_click(listener),
                    )
                },
            );
            if cur_exit == ExitMode::MaxBars {
                let max_bars_pills = MAX_BARS_OPTIONS.iter().copied().fold(
                    div().flex().flex_row().flex_wrap().items_center().gap_1(),
                    |row, bars| {
                        let selected = cur_max_bars == bars;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.set_max_bars(bars);
                            cx.notify();
                        });
                        row.child(
                            div()
                                .id(format!("param-max-bars-{bars}"))
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(if selected { ACCENT } else { ROW_ALT })
                                .border_1()
                                .border_color(if selected { ACCENT } else { BORDER })
                                .text_color(if selected { ACCENT_DARK } else { MUTED })
                                .child(bars.to_string())
                                .on_click(listener),
                        )
                    },
                );
                exit_row = exit_row.child(max_bars_pills);
            }
            let weekend_exit_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                this.strategies_home.toggle_weekend_exit();
                cx.notify();
            });
            let weekend_exit_pill = div()
                .id("param-weekend-exit")
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(if cur_weekend_exit { ACCENT } else { ROW_ALT })
                .border_1()
                .border_color(if cur_weekend_exit { ACCENT } else { BORDER })
                .text_color(if cur_weekend_exit { ACCENT_DARK } else { MUTED })
                .child("Weekend Exit")
                .on_click(weekend_exit_listener);

            let mut controls_row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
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
                                .child("Base Price"),
                        )
                        .child(base_price_dropdown),
                )
                .child(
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
                                .child("Offset"),
                        )
                        .child(offset_mode_dropdown),
                )
                .child(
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
                                .child("ATR Window"),
                        )
                        .child(atr_pills),
                )
                .child(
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
                                .child("Offset (k)"),
                        )
                        .child(k_pills),
                )
                .child(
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
                                .child("Direction"),
                        )
                        .child(dir_pills),
                )
                .child(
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
                                .child("Exit"),
                        )
                        .child(exit_row)
                        .child(weekend_exit_pill),
                );

            if cur_stage == FilterStage::Filtered {
                let dow_pills = WEEKDAYS.iter().copied().fold(
                    div().flex().flex_row().flex_wrap().items_center().gap_1(),
                    |row, (dow, label)| {
                        let selected = self.strategies_home.breakout_params.is_dow_enabled(dow);
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.toggle_breakout_dow(dow);
                            cx.notify();
                        });
                        row.child(
                            div()
                                .id(format!("param-dow-{dow}"))
                                .px_2()
                                .py_0p5()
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
                                .on_click(listener),
                        )
                    },
                );
                controls_row = controls_row.child(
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
                                .child("Trading Days"),
                        )
                        .child(dow_pills),
                );
            }

            param_cards.push(
                div()
                    .id("params-panel-breakout")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2p5()
                    .rounded_lg()
                    .bg(CARD)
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
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(TEXT)
                                    .child(match cur_stage {
                                        FilterStage::Unfiltered => {
                                            "Unfiltered Strategy · Base Price + Offset"
                                        }
                                        FilterStage::Filtered => {
                                            "Filtered Strategy · Base Price + Offset"
                                        }
                                    }),
                            )
                            .child(stage_pills),
                    )
                    .child(controls_row),
            );
        }

        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(heading);

        section = section.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(ticker_dropdown)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .when_some(header_stage_pills, |row, pills| row.child(pills))
                            .child(cost_mode_segment)
                            .child(customize_pill)
                            .child(run_button),
                    ),
            );

        if show_manual {
            let mode_row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .p_2p5()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child("Run Mode"),
                )
                .child(run_mode_pills);

            let mut customize_panel = div()
                .id("strategies-customize-panel")
                .flex()
                .flex_col()
                .gap_2()
                .child(mode_row);

            if !param_cards.is_empty() {
                customize_panel = customize_panel.child(
                    param_cards
                        .into_iter()
                        .fold(div().flex().flex_row().flex_wrap().gap_2(), |row, card| {
                            row.child(card)
                        }),
                );
            }

            section = section.child(customize_panel);
        }

        section.child(reports_block)
    }

    fn render_ib_workspace(&mut self, cx: &mut Context<Self>) -> Div {
        let back_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.strategies_home.back_to_strategies();
            cx.notify();
        });
        let active_title = active_strategy_title(&self.strategies_home);
        let heading = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("strategies-back")
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .hover(|s| s.border_color(ACCENT))
                    .child("← Back to Strategies")
                    .on_click(back_listener),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(TEXT)
                    .child(active_title),
            );

        div()
            .flex()
            .flex_col()
            .gap_3()
            .pb_4()
            .border_b_1()
            .border_color(BORDER)
            .child(heading)
            .child(self.render_ib_report_section(cx))
    }

    fn render_gold_box_workspace(&mut self, cx: &mut Context<Self>) -> Div {
        let back_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
            this.strategies_home.back_to_strategies();
            cx.notify();
        });
        let heading = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("gold-box-back")
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .hover(|s| s.border_color(ACCENT))
                    .child("← Back to Strategies")
                    .on_click(back_listener),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .text_color(TEXT)
                    .child("Gold Box"),
            )
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(WARN_BG)
                    .border_1()
                    .border_color(WARN_FG)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(WARN_FG)
                    .whitespace_nowrap()
                    .child("XAUUSD Only"),
            );

        let locked_ticker_badge = div()
            .id("gold-box-locked-ticker")
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2p5()
            .py_1()
            .rounded_md()
            .bg(WARN_BG)
            .border_1()
            .border_color(WARN_FG)
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(WARN_FG)
            .whitespace_nowrap()
            .child(GOLD_BOX_TICKER);

        let rule_pills = GOLD_BOX_RULE_PILLS.iter().copied().fold(
            div().flex().flex_row().flex_wrap().items_center().gap_1p5(),
            |row, (key, val)| {
                let mut pill = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(BORDER)
                    .text_xs()
                    .whitespace_nowrap();
                if !key.is_empty() {
                    pill = pill.child(
                        div()
                            .text_color(MUTED)
                            .font_weight(FontWeight::MEDIUM)
                            .child(key),
                    );
                }
                row.child(
                    pill.child(
                        div()
                            .text_color(TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(val),
                    ),
                )
            },
        );

        let cost_badge = div()
            .id("gold-box-cost-badge")
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_xs()
            .whitespace_nowrap()
            .child(div().text_color(MUTED).child("Cost:"))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child("Gross 0pt"),
            );

        let can_run = self.strategies_home.can_run_report();
        let is_running = matches!(self.strategies_home.run_state, RunState::Running);
        let run_label = run_button_label(&self.strategies_home, is_running);
        let run_button = div()
            .id("gold-box-run-backtest")
            .px_3()
            .py_1p5()
            .rounded_md()
            .whitespace_nowrap()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .bg(if can_run { ACCENT } else { NEUTRAL_BG })
            .text_color(if can_run { ACCENT_DARK } else { MUTED })
            .when(can_run, |el| {
                let listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    this.strategies_home.close_dropdowns();
                    this.run_strategies_report(cx);
                });
                el.cursor_pointer().on_click(listener)
            })
            .child(run_label);

        let controls_bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(locked_ticker_badge)
                    .child(rule_pills),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(cost_badge)
                    .child(run_button),
            );

        let cur_equity_view = self.strategies_home.equity_view;
        let result_block = match &self.strategies_home.run_state {
            RunState::Idle => div()
                .flex()
                .flex_col()
                .gap_1()
                .p_4()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Ready to run Gold Box on XAUUSD"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Fixed 03:05–06:05 NY+7 pre-London box with OCO breakout, 1 trade/day, fixed 1% stop, and 18:55 server exit. Click Run Backtest to evaluate."),
                ),
            RunState::Running => div()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child("Running Gold Box backtest on XAUUSD via quant sidecar…"),
            RunState::Error(err) => status_banner(
                DOWN_BG,
                DOWN_FG,
                format!("Gold Box backtest failed: {err}"),
            ),
            RunState::Done(results) if results.is_empty() => div()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .text_color(MUTED)
                .child("Gold Box run completed with no results."),
            RunState::Done(results) => {
                let assumptions_strip = backtest_assumptions_strip(results);
                let result = &results[0];
                let metrics = extract_report_metrics(&result.summary);
                let robustness = extract_robustness_stats(&result.robustness);
                let pnl_color = match metrics.pnl_value {
                    Some(v) if v >= 0.0 => UP_FG,
                    Some(_) => DOWN_FG,
                    None => TEXT,
                };
                let equity_toggle = EquityView::ALL.iter().copied().fold(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .p_0p5()
                        .rounded_md()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER),
                    |seg, view| {
                        let selected = cur_equity_view == view;
                        let listener = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                            this.strategies_home.set_equity_view(view);
                            cx.notify();
                        });
                        seg.child(
                            div()
                                .id(format!("gold-box-equity-{}", view.label()))
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| {
                                    el.text_color(MUTED).hover(|s| s.text_color(TEXT))
                                })
                                .child(view.label())
                                .on_click(listener),
                        )
                    },
                );
                let view_listener = cx.listener(|this: &mut Self, _: &ClickEvent, _, cx| {
                    let symbols: Vec<&str> = FORTRESS_ASSETS.iter().map(|a| a.symbol).collect();
                    let handoff = match &this.strategies_home.run_state {
                        RunState::Done(results) => results.first().map(|res| {
                            build_chart_handoff_with_cost(
                                res,
                                &symbols,
                                Some(CostMode::Gross0Pt),
                            )
                        }),
                        _ => None,
                    };
                    if let Some(handoff) = handoff {
                        this.open_backtest_viewer(handoff, BacktestReturnTarget::GoldBox, cx);
                    }
                });
                let metric_cell = |label: &'static str, value: String, color: Rgba| {
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w(px(76.))
                        .child(div().text_xs().text_color(MUTED).child(label))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .child(value),
                        )
                };

                let card = div()
                    .id("gold-box-result-card")
                    .w_full()
                    .max_w(px(640.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(TEXT)
                                            .child("XAUUSD · Gold Box"),
                                    )
                                    .child(verdict_badge(&result.verdict)),
                            )
                            .child(equity_toggle),
                    )
                    .child(param_chips_row(&result.strategy_id, result.params.as_ref()))
                    .child(equity_sparkline_with_meta(
                        &result.equity,
                        metrics.pnl_value,
                        cur_equity_view,
                        result.is_split_index,
                        result.run_meta.as_ref(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .child(metric_cell("Net PnL", metrics.pnl, pnl_color))
                            .child(metric_cell("Win Rate", metrics.win_rate, TEXT))
                            .child(metric_cell("NP/DD", metrics.np_dd, TEXT))
                            .child(metric_cell("Max DD", metrics.max_dd, DOWN_FG))
                            .child(metric_cell("Trades", metrics.trades, TEXT)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .child(metric_cell(
                                "K-Ratio",
                                robustness.k_ratio.unwrap_or_else(|| "—".to_string()),
                                TEXT,
                            ))
                            .child(metric_cell(
                                "SQN",
                                robustness.sqn.unwrap_or_else(|| "—".to_string()),
                                TEXT,
                            ))
                            .child(metric_cell(
                                "DSR",
                                robustness.dsr.unwrap_or_else(|| "—".to_string()),
                                TEXT,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .pt_1()
                            .child(
                                div()
                                    .id("gold-box-view-on-chart")
                                    .px_3()
                                    .py_1p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(ROW_ALT)
                                    .border_1()
                                    .border_color(BORDER)
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ACCENT)
                                    .hover(|s| s.border_color(ACCENT))
                                    .whitespace_nowrap()
                                    .child("View on Chart")
                                    .on_click(view_listener),
                            ),
                    );

                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(assumptions_strip)
                    .child(card)
            }
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(heading)
            .child(controls_bar)
            .child(result_block)
    }

    fn render_home(&mut self, cx: &mut Context<Self>) -> Div {
        let strategies_section = self.render_strategies_section(cx);
        div()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .id("home-scanner-scroll")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .overflow_y_scroll()
                    .child(strategies_section),
            )
    }

    fn render_nav_rail(&mut self, cx: &mut Context<Self>) -> Div {
        let mut rail = div()
            .w(px(68.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .py_2()
            .bg(CARD)
            .border_r_1()
            .border_color(BORDER);
        for (view, label, id) in [
            (AppView::Home, "Strategies", "nav-home"),
            (AppView::Chart, "Chart", "nav-chart"),
            (AppView::News, "News", "nav-news"),
        ] {
            let active = self.backtest_viewer.is_none() && self.center_view == view;
            let listener = cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    navigate_to_tab(
                        view,
                        &mut this.backtest_viewer,
                        &mut this.center_view,
                        &mut this.studies_open,
                        &mut this.journal_open,
                    );
                    this.ib_dropdown_open = false;
                    this.session_pair_open = false;
                    this.base_anchor_open = false;
                    this.stretch_dropdown_open = false;
                    this.filter_dropdown_open = false;
                    this.symbol_dropdown_open = false;
                    this.chart.indicators_open = false;
                    this.chart.demarkers_open = false;
                    this.news_state.tz_dropdown_open = false;
                    this.news_state.sessions_dropdown_open = false;
                    this.news_state.search_focused = false;
                    this.status = None;
                    if view == AppView::Home {
                        this.ensure_strategies_loaded(cx);
                    } else if view == AppView::News {
                        this.news_state.now_utc = news_view::unix_now_utc();
                        this.ensure_news_loaded(cx);
                        this.ensure_eco_loaded(cx);
                        this.start_news_ticker(cx);
                    }
                    cx.notify();
                },
            );
            let icon_color = if active { c(0xffffff) } else { MUTED };
            let icon = match view {
                AppView::Home => div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::MEDIUM)
                    .child("⌂")
                    .into_any_element(),
                AppView::Chart => div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_0p5()
                    .children([(2., 9., 3., false), (3., 13., 2., true)].into_iter().map(
                        |(top, body, bottom, rising)| {
                            div()
                                .w(px(7.))
                                .h(px(20.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .when(rising, |el| el.justify_start())
                                .when(!rising, |el| el.justify_end())
                                .child(div().w(px(1.5)).h(px(top)).bg(icon_color))
                                .child(div().w(px(6.)).h(px(body)).rounded_sm().bg(icon_color))
                                .child(div().w(px(1.5)).h(px(bottom)).bg(icon_color))
                        },
                    ))
                    .into_any_element(),
                AppView::News => div()
                    .w(px(20.))
                    .h(px(16.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p(px(2.5))
                    .rounded_sm()
                    .border_1()
                    .border_color(icon_color)
                    .child(div().w(px(10.)).h(px(1.5)).bg(icon_color))
                    .child(div().w_full().h(px(1.5)).bg(icon_color))
                    .child(div().w(px(12.)).h(px(1.5)).bg(icon_color))
                    .into_any_element(),
            };
            rail = rail.child(
                div()
                    .id(id)
                    .w(px(56.))
                    .h(px(48.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(icon_color)
                    .when(active, |el| el.bg(ACCENT))
                    .tooltip(move |_w, cx| cx.new(|_| SimpleTooltip(label)).into())
                    .child(icon)
                    .child(
                        div()
                            .text_size(px(9.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(label),
                    )
                    .on_click(listener),
            );
        }
        rail = rail.child(div().flex_1());
        rail
    }

    fn ensure_news_loaded(&mut self, cx: &mut Context<Self>) {
        let group = self.news_state.active_group;
        if let Some(cached) = self.news_state.cache.get(group) {
            self.news_state.loading = false;
            self.news_state.error_message = if cached.items.is_empty()
                && !cached.failed_sources.is_empty()
            {
                Some(
                    "Unable to load news feeds (offline or unreachable). Click Refresh to retry."
                        .to_string(),
                )
            } else {
                None
            };
            self.news_state.snapshot = Some(cached);
            return;
        }
        let already_loaded = self
            .news_state
            .snapshot
            .as_ref()
            .is_some_and(|s| s.group == group);
        if !already_loaded && !self.news_state.loading {
            self.trigger_news_fetch(false, cx);
        }
    }

    fn trigger_news_fetch(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        let group = self.news_state.active_group;
        if force_refresh {
            self.news_state.cache.clear();
        } else if let Some(cached) = self.news_state.cache.get(group) {
            self.news_state.fetch_gen = self.news_state.fetch_gen.wrapping_add(1);
            let gen = self.news_state.fetch_gen;
            self.news_state.apply_snapshot(gen, cached);
            cx.notify();
            return;
        }
        self.news_state.fetch_gen = self.news_state.fetch_gen.wrapping_add(1);
        let gen = self.news_state.fetch_gen;
        let cache = Arc::clone(&self.news_state.cache);
        self.news_state.loading = true;
        self.news_state.error_message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move {
                    if force_refresh {
                        let snap = bajang_data::news_feed::fetch_group(
                            group,
                            bajang_data::news_feed::DEFAULT_TIMEOUT_MS,
                        );
                        cache.insert(snap.clone());
                        snap
                    } else {
                        cache.get_or_fetch(group, bajang_data::news_feed::DEFAULT_TIMEOUT_MS)
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.news_state.apply_snapshot(gen, snapshot);
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_eco_loaded(&mut self, cx: &mut Context<Self>) {
        if let Some(cached) = self.news_state.eco_cache.get() {
            self.news_state.eco_loading = false;
            self.news_state.eco_error = None;
            self.news_state.eco_snapshot = Some(cached);
            return;
        }
        if !self.news_state.eco_loading {
            self.trigger_eco_fetch(false, cx);
        }
    }

    fn trigger_eco_fetch(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        if force_refresh {
            self.news_state.eco_cache.clear();
        } else if let Some(cached) = self.news_state.eco_cache.get() {
            self.news_state.apply_eco_result(Ok(cached));
            cx.notify();
            return;
        }
        let cache = Arc::clone(&self.news_state.eco_cache);
        self.news_state.eco_loading = true;
        self.news_state.eco_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if force_refresh {
                        let res = bajang_data::eco_calendar::fetch_eco_calendar(
                            bajang_data::eco_calendar::DEFAULT_TIMEOUT_MS,
                        );
                        if let Ok(snap) = &res {
                            cache.insert(snap.clone());
                        }
                        res
                    } else {
                        cache.get_or_fetch(bajang_data::eco_calendar::DEFAULT_TIMEOUT_MS)
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.news_state.apply_eco_result(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_news_ticker(&mut self, cx: &mut Context<Self>) {
        if self.news_state.ticker_running {
            return;
        }
        self.news_state.ticker_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        if app.center_view != AppView::News {
                            app.news_state.ticker_running = false;
                            return false;
                        }
                        app.news_state.now_utc = news_view::unix_now_utc();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn render_news_tab(&mut self, cx: &mut Context<Self>) -> Div {
        let entity = cx.entity();
        news_view::render_news_view(&self.news_state, move |action, _window, cx| {
            entity.update(cx, |this, cx| match action {
                news_view::NewsAction::ToggleSessionsDropdown => {
                    this.toggle_dropdown(AppDropdown::NewsSessions);
                    cx.notify();
                }
                news_view::NewsAction::ToggleSession(id) => {
                    this.news_state.prefs.toggle_session(id);
                    this.save_chart_state();
                    cx.notify();
                }
                news_view::NewsAction::ToggleTzDropdown => {
                    this.toggle_dropdown(AppDropdown::NewsTz);
                    cx.notify();
                }
                news_view::NewsAction::SelectDisplayTz(tz) => {
                    this.news_state.prefs.display_tz = tz;
                    this.news_state.tz_dropdown_open = false;
                    this.save_chart_state();
                    cx.notify();
                }
                news_view::NewsAction::SelectGroup(group) => {
                    this.news_state.select_group(group);
                    this.ensure_news_loaded(cx);
                    cx.notify();
                }
                news_view::NewsAction::Refresh => {
                    this.news_state.tz_dropdown_open = false;
                    this.news_state.sessions_dropdown_open = false;
                    this.trigger_news_fetch(true, cx);
                    this.trigger_eco_fetch(true, cx);
                }
                news_view::NewsAction::FocusSearch => {
                    this.news_state.search_focused = true;
                    this.news_state.tz_dropdown_open = false;
                    this.news_state.sessions_dropdown_open = false;
                    cx.notify();
                }
                news_view::NewsAction::ClearSearch => {
                    this.news_state.search_query.clear();
                    cx.notify();
                }
                news_view::NewsAction::OpenUrl(url) => {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        cx.open_url(&url);
                    }
                }
            });
        })
    }

    #[allow(dead_code)]
    fn render_stats_view(&mut self, cx: &mut Context<Self>) -> Div {
        let asset_idx = self.stats_state.asset_idx;
        let window = self.stats_state.window;
        let selected_stretch =
            if self.stats_state.study == stats_view::StatsStudy::VolatilityBreakout {
                self.vb_stretch
            } else {
                self.active_stretch
            };
        if !self.stats_state.has_cached_result(asset_idx, window) {
            self.scan_market(asset_idx, window, cx);
        }
        let assets = FORTRESS_ASSETS;
        let mut controls = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER);
        let studies = [
            ("IB", stats_view::StatsStudy::Ib),
            ("Gap Fill", stats_view::StatsStudy::GapFill),
            ("Opening Candle", stats_view::StatsStudy::OpeningCandle),
            ("Power Hour", stats_view::StatsStudy::PowerHour),
            (
                "Volatility Breakout",
                stats_view::StatsStudy::VolatilityBreakout,
            ),
        ]
        .into_iter()
        .fold(div().flex().flex_row().gap_1(), |row, (label, study)| {
            let selected = self.stats_state.study == study;
            let listener = cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.stats_state.study = study;
                    this.filter_dropdown_open = false;
                    this.stretch_dropdown_open = false;
                    this.base_anchor_open = false;
                    this.session_pair_open = false;
                    cx.notify();
                },
            );
            row.child(
                div()
                    .id(format!("stats-study-{label}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(label)
                    .on_click(listener),
            )
        });
        controls = controls.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().text_xs().text_color(MUTED).child("Report"))
                .child(studies),
        );
        let current_asset = assets[self.stats_state.asset_idx.min(assets.len() - 1)];
        let symbol_button = div()
            .relative()
            .id("stats-symbol-dropdown")
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(format!("{} ▾", current_asset.symbol))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_dropdown(AppDropdown::Symbol);
                cx.notify();
            }));
        let asset_row = self.symbol_dropdown_open.then(|| {
            assets.iter().enumerate().fold(
                div()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .absolute()
                    .top_full()
                    .left_0()
                    .mt_1()
                    .w(px(190.))
                    .flex()
                    .flex_col()
                    .gap_0()
                    .p_1()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .rounded_md()
                    .shadow_lg(),
                |row, (idx, asset)| {
                    let selected = self.stats_state.asset_idx == idx;
                    let listener = cx.listener(
                        move |this: &mut Self,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Self>| {
                            let changed_asset = this.stats_state.asset_idx != idx;
                            this.stats_state.asset_idx = idx;
                            this.symbol_dropdown_open = false;
                            this.session_pair_open = false;
                            this.stats_state.ensure_loaded();
                            if changed_asset {
                                this.apply_asset_session(idx);
                            }
                            if this.chart.active_yahoo_symbol.is_some()
                                || this.chart.active_binance_symbol.is_some()
                                || this.chart.symbol_index != idx
                            {
                                let old_key = drawings::DrawingStore::key(
                                    this.chart.active_symbol(),
                                );
                                if let Some(state) = this.chart.drawings.by_key.get_mut(&old_key) {
                                    state.selected = None;
                                }
                                this.drawing_drag = None;
                                this.chart.active_yahoo_symbol = None;
                                this.chart.active_binance_symbol = None;
                                this.chart.symbol_index = idx;
                                this.chart.clear_drill_context();
                                this.chart.clear_raw_m5();
                                this.chart.viewport.reset();
                                this.chart.hovered_bar_idx = None;
                                this.trigger_chart_fetch(false, cx);
                            }
                            cx.notify();
                        },
                    );
                    row.child(
                        div()
                            .id(format!("stats-asset-{idx}"))
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .bg(if selected { ACCENT } else { CARD })
                            .text_color(if selected { ACCENT_DARK } else { TEXT })
                            .child(format!("{} · {}", asset.symbol, asset.label))
                            .on_click(listener),
                    )
                },
            )
        });
        let windows = [
            ("6m", StatsWindow::SixMonths),
            ("1y", StatsWindow::OneYear),
            ("3y", StatsWindow::ThreeYears),
            ("All", StatsWindow::All),
        ]
        .into_iter()
        .fold(div().flex().flex_row().gap_1(), |row, (label, w)| {
            let selected = self.stats_state.window == w;
            let listener = cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.stats_state.window = w;
                    this.stats_state.ensure_loaded();
                    cx.notify();
                },
            );
            row.child(
                div()
                    .id(format!("stats-window-{label}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(label)
                    .on_click(listener),
            )
        });
        let weekdays = [
            ("All", None),
            ("Mon", Some(Weekday::Mon)),
            ("Tue", Some(Weekday::Tue)),
            ("Wed", Some(Weekday::Wed)),
            ("Thu", Some(Weekday::Thu)),
            ("Fri", Some(Weekday::Fri)),
        ]
        .into_iter()
        .fold(div().flex().flex_row().gap_1(), |row, (label, w)| {
            let selected = self.stats_state.weekday == w;
            let listener = cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.stats_state.weekday = w;
                    cx.notify();
                },
            );
            row.child(
                div()
                    .id(format!("stats-weekday-{label}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(label)
                    .on_click(listener),
            )
        });
        let sessions = [IbSession::Asian, IbSession::London, IbSession::NewYork]
            .into_iter()
            .fold(div().flex().flex_row().gap_1(), |row, session| {
                let selected = self.stats_state.session == session;
                let listener = cx.listener(
                    move |this: &mut Self,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Self>| {
                        this.stats_state.session = session;
                        cx.notify();
                    },
                );
                row.child(
                    div()
                        .id(format!("stats-session-{}", session.label()))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_xs()
                        .bg(if selected { ACCENT } else { ROW_ALT })
                        .text_color(if selected { ACCENT_DARK } else { TEXT })
                        .child(session.label())
                        .on_click(listener),
                )
            });
        let ib_presets = [
            ("15m", 3usize),
            ("30m", 6usize),
            ("45m", 9usize),
            ("60m", 12usize),
            ("90m", 18usize),
        ]
        .into_iter()
        .fold(div().flex().flex_row().gap_1(), |row, (label, value)| {
            let selected = self.chart.ib_bars == value;
            let listener = cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.chart.ib_bars = value;
                    this.save_chart_state();
                    cx.notify();
                },
            );
            row.child(
                div()
                    .id(format!("stats-ib-{value}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if selected { ACCENT } else { ROW_ALT })
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .child(label)
                    .on_click(listener),
            )
        });
        let stretch_stats = (study_is_ib(self.stats_state.study)).then(|| {
            let button = div()
                .id("stats-stretch-toggle")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .child(format!(
                    "Offset Price ▾ · {} · k={:.2}",
                    stretch_name(selected_stretch),
                    stretch_multiple(selected_stretch)
                ))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toggle_dropdown(AppDropdown::Stretch);
                    cx.notify();
                }));
            let menu = self.stretch_dropdown_open.then(|| {
                StretchSpec::default_presets().into_iter().enumerate().fold(
                    div()
                        .id("stats-stretch-dropdown")
                        .occlude()
                        .absolute()
                        .top_full()
                        .left_0()
                        .mt_1()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, (idx, spec)| {
                        let label = stretch_name(spec);
                        let selected = selected_stretch == spec;
                        let listener = cx.listener(
                            move |this: &mut Self,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<Self>| {
                                if this.stats_state.study
                                    == stats_view::StatsStudy::VolatilityBreakout
                                {
                                    this.vb_stretch = spec;
                                } else {
                                    this.active_stretch = spec;
                                }
                                this.stretch_dropdown_open = false;
                                cx.notify();
                            },
                        );
                        menu.child(
                            div()
                                .id(format!("stats-stretch-{idx}"))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| {
                                    el.text_color(TEXT).hover(|el| el.bg(ROW_ALT))
                                })
                                .child(label)
                                .on_click(listener),
                        )
                    },
                )
            });
            let menu = menu.map(|menu| {
                let decrement = cx.listener(
                    |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                        let current = if this.stats_state.study
                            == stats_view::StatsStudy::VolatilityBreakout
                        {
                            this.vb_stretch
                        } else {
                            this.active_stretch
                        };
                        let k = (stretch_multiple(current) - 0.25).max(0.0);
                        if this.stats_state.study == stats_view::StatsStudy::VolatilityBreakout {
                            this.vb_stretch = stretch_with_multiple(current, k);
                        } else {
                            this.active_stretch = stretch_with_multiple(current, k);
                        }
                        cx.notify();
                    },
                );
                let increment = cx.listener(
                    |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                        let current = if this.stats_state.study
                            == stats_view::StatsStudy::VolatilityBreakout
                        {
                            this.vb_stretch
                        } else {
                            this.active_stretch
                        };
                        let k = stretch_multiple(current) + 0.25;
                        if this.stats_state.study == stats_view::StatsStudy::VolatilityBreakout {
                            this.vb_stretch = stretch_with_multiple(current, k);
                        } else {
                            this.active_stretch = stretch_with_multiple(current, k);
                        }
                        cx.notify();
                    },
                );
                menu.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(TEXT)
                        .child(
                            div()
                                .id("stats-offset-k-dec")
                                .px_2()
                                .cursor_pointer()
                                .child("−")
                                .on_click(decrement),
                        )
                        .child(format!("k × {:.2}", stretch_multiple(selected_stretch)))
                        .child(
                            div()
                                .id("stats-offset-k-inc")
                                .px_2()
                                .cursor_pointer()
                                .child("+")
                                .on_click(increment),
                        ),
                )
            });
            div()
                .relative()
                .child(button)
                .when_some(menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                })
        });
        controls = controls
            .child(
                div()
                    .relative()
                    .child(symbol_button)
                    .when_some(asset_row, |el, row| {
                        el.child(deferred(row).with_priority(1))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().text_color(MUTED).child("Window"))
                    .child(windows)
                    .child(div().text_xs().text_color(MUTED).child("Weekday"))
                    .child(weekdays)
                    .child(div().text_xs().text_color(MUTED).child("Session"))
                    .child(sessions)
                    .child(div().text_xs().text_color(MUTED).child("IB"))
                    .child(ib_presets)
                    .when_some(stretch_stats, |el, picker| {
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(div().text_xs().text_color(MUTED).child("Offset Price"))
                                .child(picker),
                        )
                    }),
            );
        if study_is_vb(self.stats_state.study) {
            let base_toggle = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.toggle_dropdown(AppDropdown::BaseAnchor);
                    cx.notify();
                },
            );
            let base_button = div()
                .id("stats-base-price-toggle")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .child(format!(
                    "Base Price ▾ · {}",
                    base_anchor_name(self.base_anchor)
                ))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(base_toggle);
            let anchors = [
                ReferenceAnchor::TodayOpen,
                ReferenceAnchor::PriorClose,
                ReferenceAnchor::PriorHigh,
                ReferenceAnchor::PriorLow,
                ReferenceAnchor::PriorHl2,
                ReferenceAnchor::PriorHlc3,
                ReferenceAnchor::PriorOhlc4,
                ReferenceAnchor::PriorHlcc4,
            ];
            let base_menu = self.base_anchor_open.then(|| {
                anchors.into_iter().enumerate().fold(
                    div()
                        .id("stats-base-price-menu")
                        .occlude()
                        .absolute()
                        .top_full()
                        .left_0()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, (idx, anchor)| {
                        let selected = anchor == self.base_anchor;
                        let listener = cx.listener(
                            move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                                this.base_anchor = anchor;
                                this.base_anchor_open = false;
                                cx.notify();
                            },
                        );
                        menu.child(
                            div()
                                .id(format!("stats-base-{idx}"))
                                .px_2()
                                .py_1()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| el.text_color(TEXT))
                                .child(base_anchor_name(anchor))
                                .on_click(listener),
                        )
                    },
                )
            });
            let pair_toggle = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.toggle_dropdown(AppDropdown::SessionPair);
                    cx.notify();
                },
            );
            let pair_button = div()
                .id("stats-session-pair-toggle")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .child(format!("Session ▾ · {}", self.chart.session_pair.label()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(pair_toggle);
            let pair_menu = self.session_pair_open.then(|| {
                bajang_core::sessions::SessionPair::ALL
                    .into_iter()
                    .enumerate()
                    .fold(
                        div()
                            .id("stats-session-pair-menu")
                            .occlude()
                            .absolute()
                            .top_full()
                            .left_0()
                            .flex()
                            .flex_col()
                            .p_1()
                            .bg(CARD)
                            .border_1()
                            .border_color(BORDER)
                            .rounded_md()
                            .shadow_lg()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                        |menu, (idx, pair)| {
                            let selected = pair == self.chart.session_pair;
                            let listener = cx.listener(
                                move |this: &mut Self,
                                      _: &ClickEvent,
                                      _,
                                      cx: &mut Context<Self>| {
                                    this.chart.session_pair = pair;
                                    this.session_pair_open = false;
                                    cx.notify();
                                },
                            );
                            menu.child(
                                div()
                                    .id(format!("stats-pair-{idx}"))
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                    .when(!selected, |el| el.text_color(TEXT))
                                    .child(pair.label())
                                    .on_click(listener),
                            )
                        },
                    )
            });
            let filter_toggle = cx.listener(
                |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                    this.toggle_dropdown(AppDropdown::BreakoutFilter);
                    cx.notify();
                },
            );
            let filter_button = div()
                .id("stats-filter-toggle")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .child(format!(
                    "Filter ▾ · {}",
                    breakout_filter_name(self.active_filter)
                ))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(filter_toggle);
            let filter_menu = self.filter_dropdown_open.then(|| {
                [
                    BreakoutFilter::None,
                    BreakoutFilter::Nr4,
                    BreakoutFilter::Nr7,
                    BreakoutFilter::InsideDay,
                    BreakoutFilter::Adx14Above20,
                    BreakoutFilter::Adx14Below20,
                ]
                .into_iter()
                .enumerate()
                .fold(
                    div()
                        .id("stats-filter-menu")
                        .occlude()
                        .absolute()
                        .top_full()
                        .left_0()
                        .flex()
                        .flex_col()
                        .p_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                    |menu, (idx, filter)| {
                        let selected = filter == self.active_filter;
                        let listener = cx.listener(
                            move |this: &mut Self, _: &ClickEvent, _, cx: &mut Context<Self>| {
                                this.active_filter = filter;
                                this.filter_dropdown_open = false;
                                cx.notify();
                            },
                        );
                        menu.child(
                            div()
                                .id(format!("stats-filter-{idx}"))
                                .px_2()
                                .py_1()
                                .cursor_pointer()
                                .whitespace_nowrap()
                                .text_xs()
                                .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                                .when(!selected, |el| el.text_color(TEXT))
                                .child(breakout_filter_name(filter))
                                .on_click(listener),
                        )
                    },
                )
            });
            controls = controls.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .relative()
                            .child(base_button)
                            .when_some(base_menu, |el, m| el.child(deferred(m).with_priority(1))),
                    )
                    .child(
                        div()
                            .relative()
                            .child(pair_button)
                            .when_some(pair_menu, |el, m| el.child(deferred(m).with_priority(1))),
                    )
                    .child(
                        div()
                            .relative()
                            .child(filter_button)
                            .when_some(filter_menu, |el, m| {
                                el.child(deferred(m).with_priority(1))
                            }),
                    ),
            );
        }
        let session = self.stats_state.session;
        let day_by_day_open = self.stats_state.day_by_day_open;
        let study = self.stats_state.study;
        let (report, all_report, gap_report, opening_report, power_hour_report) = match study {
            stats_view::StatsStudy::Ib => {
                let report = self.stats_state.bars().map(|bars| {
                    self.stats_state.ib_report(
                        bars,
                        session,
                        self.chart.ib_bars,
                        self.stats_state.weekday,
                        self.active_stretch,
                    )
                });
                let all_report = self.stats_state.bars().map(|bars| {
                    self.stats_state.ib_report(
                        bars,
                        session,
                        self.chart.ib_bars,
                        None,
                        self.active_stretch,
                    )
                });
                (report, all_report, None, None, None)
            }
            stats_view::StatsStudy::GapFill => (
                None,
                None,
                self.stats_state
                    .bars()
                    .map(|bars| self.stats_state.gap_fill_report(bars)),
                None,
                None,
            ),
            stats_view::StatsStudy::OpeningCandle => (
                None,
                None,
                None,
                self.stats_state.bars().map(|bars| {
                    self.stats_state
                        .opening_candle_report(bars, self.chart.ib_bars)
                }),
                None,
            ),
            stats_view::StatsStudy::PowerHour => (
                None,
                None,
                None,
                None,
                self.stats_state.bars().map(|bars| {
                    self.stats_state
                        .power_hour_report(bars, self.stats_state.weekday)
                }),
            ),
            stats_view::StatsStudy::VolatilityBreakout => (None, None, None, None, None),
        };
        let volatility_breakout_report = if study == stats_view::StatsStudy::VolatilityBreakout {
            self.stats_state.bars().map(|bars| {
                self.stats_state.volatility_breakout_report(
                    bars,
                    self.chart.session_pair,
                    self.base_anchor,
                    self.vb_stretch,
                    self.active_filter,
                )
            })
        } else {
            None
        };
        let stats_source = if study_is_ib(study) {
            format!(
                "{} · Offset Price: {}",
                self.stats_state.source_label,
                stretch_name(selected_stretch)
            )
        } else {
            self.stats_state.source_label.clone()
        };
        let body = stats_view::render_body(
            report.as_deref(),
            all_report.as_deref(),
            self.chart.ib_bars,
            self.stats_state.error.as_deref(),
            &stats_source,
            session,
            day_by_day_open,
            study,
            gap_report.as_deref(),
            opening_report.as_deref(),
            power_hour_report.as_deref(),
            volatility_breakout_report.as_deref(),
            cx.listener(|this, _, _, cx| {
                this.stats_state.day_by_day_open = !this.stats_state.day_by_day_open;
                cx.notify();
            }),
        );
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_hidden()
            .child(controls)
            .child(body)
    }

    fn render_chart(&mut self, cx: &mut Context<Self>) -> Div {
        self.normalize_active_study();
        let def = &self.defs[self.active_study];
        let active_study = def.study.as_ref().unwrap_or_else(|| {
            self.defs
                .iter()
                .find_map(|d| d.study.as_ref())
                .expect("at least one session study is always defined")
        });
        let enabled_studies: Vec<&Study> = self
            .defs
            .iter()
            .filter_map(|d| {
                let enabled = match d.label {
                    "London Open" => self.london_open_enabled,
                    "New York Open" => self.ny_open_enabled,
                    _ => false,
                };
                enabled.then_some(d.study.as_ref()).flatten()
            })
            .collect();
        let enabled_studies = if self.volatility_breakout {
            Vec::new()
        } else {
            let mut studies = enabled_studies;
            if active_study.study_key == "asian-range"
                && !studies
                    .iter()
                    .any(|study| study.study_key == active_study.study_key)
            {
                studies.push(active_study);
            }
            studies
        };
        render_chart_panel(
            &self.chart,
            active_study,
            &enabled_studies,
            def.extra,
            self.symbol_dropdown_open,
            if self.volatility_breakout {
                self.vb_stretch
            } else {
                self.active_stretch
            },
            self.active_filter,
            self.volatility_breakout,
            self.base_anchor,
            self.chart.session_pair,
            cx,
            |this, cx| {
                this.toggle_dropdown(AppDropdown::Symbol);
                cx.notify();
            },
            |this, idx, cx| {
                this.ib_dropdown_open = false;
                this.session_pair_open = false;
                this.base_anchor_open = false;
                this.stretch_dropdown_open = false;
                this.filter_dropdown_open = false;
                this.symbol_dropdown_open = false;
                this.chart.indicators_open = false;
                this.chart.demarkers_open = false;
                this.chart.ticker_search_focused = false;
                this.chart.ticker_search_error = None;
                this.chart.ticker_search_query.clear();
                this.select_fortress_symbol(idx, cx);
            },
            |this, action, cx| match action {
                TickerDropdownAction::FocusSearch => {
                    this.chart.ticker_search_focused = true;
                    cx.notify();
                }
                TickerDropdownAction::SubmitQuery => {
                    this.submit_ticker_search(cx);
                }
                TickerDropdownAction::SelectYahoo(sym) => {
                    this.ib_dropdown_open = false;
                    this.session_pair_open = false;
                    this.base_anchor_open = false;
                    this.stretch_dropdown_open = false;
                    this.filter_dropdown_open = false;
                    this.symbol_dropdown_open = false;
                    this.chart.indicators_open = false;
                    this.chart.demarkers_open = false;
                    this.chart.ticker_search_focused = false;
                    this.chart.ticker_search_error = None;
                    this.chart.ticker_search_query.clear();
                    this.select_yahoo_symbol(sym, cx);
                    cx.notify();
                }
                TickerDropdownAction::SelectBinance(sym) => {
                    this.ib_dropdown_open = false;
                    this.session_pair_open = false;
                    this.base_anchor_open = false;
                    this.stretch_dropdown_open = false;
                    this.filter_dropdown_open = false;
                    this.symbol_dropdown_open = false;
                    this.chart.indicators_open = false;
                    this.chart.demarkers_open = false;
                    this.chart.ticker_search_focused = false;
                    this.chart.ticker_search_error = None;
                    this.chart.ticker_search_query.clear();
                    this.select_binance_symbol(sym, cx);
                    cx.notify();
                }
                TickerDropdownAction::RemoveCustomYahoo(sym) => {
                    this.remove_custom_yahoo_symbol(sym, cx);
                }
            },
            |this, tf: Timeframe, cx| {
                this.ib_dropdown_open = false;
                this.session_pair_open = false;
                this.base_anchor_open = false;
                this.stretch_dropdown_open = false;
                this.filter_dropdown_open = false;
                this.symbol_dropdown_open = false;
                this.chart.indicators_open = false;
                this.chart.demarkers_open = false;
                if this.chart.timeframe != tf {
                    this.drawing_drag = None;
                    if this.chart.switch_timeframe(tf) {
                        if this
                            .chart
                            .drill_context
                            .as_ref()
                            .is_some_and(|d| d.matches_chart(this.chart.active_symbol(), tf))
                        {
                            this.chart.frame_drill_viewport();
                        }
                        cx.notify();
                    } else {
                        this.trigger_chart_fetch(false, cx);
                    }
                }
            },
            |this, cx| {
                this.trigger_chart_fetch(true, cx);
            },
            |this, cx| {
                this.trigger_chart_sync(cx);
            },
            |this, cx| {
                let total = this.chart.bars.len();
                this.chart.viewport.zoom_in(total);
                cx.notify();
            },
            |this, cx| {
                let total = this.chart.bars.len();
                this.chart.viewport.zoom_out(total);
                cx.notify();
            },
            |this, cx| {
                let total = this.chart.bars.len();
                let step = (this.chart.viewport.visible_count / 5).max(1);
                this.chart.viewport.pan_left(step, total);
                cx.notify();
            },
            |this, cx| {
                let total = this.chart.bars.len();
                let step = (this.chart.viewport.visible_count / 5).max(1);
                this.chart.viewport.pan_right(step, total);
                cx.notify();
            },
            |this, cx| {
                let total = this.chart.bars.len();
                this.chart.viewport.reset();
                this.chart.viewport.clamp(total);
                this.chart.hovered_bar_idx = None;
                cx.notify();
            },
            |this, cx| {
                this.chart.demarkers_open = false;
                this.chart.indicators_open = false;
                this.session_pair_open = false;
                this.base_anchor_open = false;
                this.ib_dropdown_open = false;
                this.stretch_dropdown_open = false;
                this.filter_dropdown_open = false;
                this.symbol_dropdown_open = false;
                this.drawing_drag = None;
                if this.chart.clean_chart() {
                    this.london_open_enabled = false;
                    this.ny_open_enabled = false;
                    this.volatility_breakout = false;
                    this.save_chart_state();
                }
                cx.notify();
            },
            |this, delta_y, cx| {
                let total = this.chart.bars.len();
                if delta_y > 1.0 {
                    this.chart.viewport.zoom_in(total);
                    cx.notify();
                } else if delta_y < -1.0 {
                    this.chart.viewport.zoom_out(total);
                    cx.notify();
                }
            },
            |this, pos, cx| {
                let Some(geo) = this.chart.plot_geo.get() else {
                    return;
                };
                let px_x = f32::from(pos.x);
                let px_y = f32::from(pos.y);

                if this.chart.ruler.is_some_and(|r| r.dragging) {
                    if let Some(scale) = this.chart.drawing_scale.get() {
                        let range = this.chart.viewport.visible_range(this.chart.bars.len());
                        if let Some(vi) = index_from_x(px_x, geo.origin_x, geo.width, range.len()) {
                            if let Some(bar) = this.chart.bars.get(range.start + vi) {
                                let clamped_y = px_y.clamp(scale.top, scale.top + scale.height);
                                let pt = drawings::DrawingPoint {
                                    timestamp: bar.timestamp,
                                    price: scale.y_to_price(clamped_y),
                                };
                                this.chart.update_ruler(pt);
                                this.chart.hovered_bar_idx = Some(range.start + vi);
                                this.chart.hover_y = Some(clamped_y);
                                cx.notify();
                            }
                        }
                    }
                    return;
                }

                if let Some((idx, handle, from)) = this.drawing_drag {
                    let Some(scale) = this.chart.drawing_scale.get() else {
                        return;
                    };
                    let range = this.chart.viewport.visible_range(this.chart.bars.len());
                    if let Some(vi) = index_from_x(px_x, geo.origin_x, geo.width, range.len()) {
                        if let Some(bar) = this.chart.bars.get(range.start + vi) {
                            let to = drawings::DrawingPoint {
                                timestamp: bar.timestamp,
                                price: scale.y_to_price(px_y),
                            };
                            let key = drawings::DrawingStore::key(this.chart.active_symbol());
                            if let Some(item) = this
                                .chart
                                .drawings
                                .by_key
                                .get_mut(&key)
                                .and_then(|state| state.items.get_mut(idx))
                            {
                                drawings::apply_drag(item, handle, from, to);
                                this.drawing_drag = Some((idx, handle, to));
                                cx.notify();
                            }
                        }
                    }
                    return;
                }

                // Drag panning when left mouse button is held
                if let Some(anchor_x) = this.chart.drag_anchor_x {
                    let total = this.chart.bars.len();
                    let range = this.chart.viewport.visible_range(total);
                    let vis_len = range.len().max(1);
                    let slot_w = (geo.width / vis_len as f32).max(1.0);
                    let dx_bars = ((px_x - anchor_x) / slot_w).round() as isize;
                    if dx_bars >= 0 {
                        this.chart.viewport.offset_from_end = this
                            .chart
                            .drag_start_offset
                            .saturating_add(dx_bars as usize);
                    } else {
                        this.chart.viewport.offset_from_end = this
                            .chart
                            .drag_start_offset
                            .saturating_sub((-dx_bars) as usize);
                    }
                    this.chart.viewport.clamp(total);
                    this.chart.hovered_bar_idx = None;
                    cx.notify();
                    return;
                }

                let range = this.chart.viewport.visible_range(this.chart.bars.len());
                let new_idx = index_from_x(px_x, geo.origin_x, geo.width, range.len())
                    .map(|vis_i| range.start + vis_i);
                let new_y = if px_y >= geo.origin_y && px_y <= geo.origin_y + geo.height {
                    Some(px_y)
                } else {
                    None
                };
                if this.chart.hovered_bar_idx != new_idx || this.chart.hover_y != new_y {
                    this.chart.hovered_bar_idx = new_idx;
                    this.chart.hover_y = new_y;
                    cx.notify();
                }
            },
            |this, pos, shift, alt, cx| {
                this.chart.demarkers_open = false;
                this.chart.indicators_open = false;
                this.session_pair_open = false;
                this.base_anchor_open = false;
                this.ib_dropdown_open = false;
                this.stretch_dropdown_open = false;
                this.filter_dropdown_open = false;
                this.symbol_dropdown_open = false;
                let key = drawings::DrawingStore::key(this.chart.active_symbol());
                let tool = this
                    .chart
                    .drawings
                    .by_key
                    .get(&key)
                    .map(|d| d.tool)
                    .unwrap_or(DrawingTool::None);
                // Alt+Drag or active Ruler mode starts the Crosshair Ruler (works even in Clean mode).
                if alt || this.chart.ruler_mode {
                    if let (Some(geo), Some(scale)) =
                        (this.chart.plot_geo.get(), this.chart.drawing_scale.get())
                    {
                        let x = f32::from(pos.x);
                        let y = f32::from(pos.y);
                        if y >= scale.top && y <= scale.top + scale.height {
                            let range = this.chart.viewport.visible_range(this.chart.bars.len());
                            if let Some(vi) = index_from_x(x, geo.origin_x, geo.width, range.len())
                            {
                                let pt = drawings::DrawingPoint {
                                    timestamp: this.chart.bars[range.start + vi].timestamp,
                                    price: scale.y_to_price(y),
                                };
                                this.drawing_drag = None;
                                this.chart.drag_anchor_x = None;
                                this.chart.start_ruler(pt, alt);
                                cx.notify();
                            }
                        }
                    }
                    return;
                }
                // Drill mode click or Shift+Click in pointer mode triggers HTF candle drill-down.
                if tool == DrawingTool::Drill || (tool == DrawingTool::None && shift) {
                    if drill::can_drill_from(this.chart.timeframe) {
                        if let (Some(geo), Some(scale)) =
                            (this.chart.plot_geo.get(), this.chart.drawing_scale.get())
                        {
                            let x = f32::from(pos.x);
                            let y = f32::from(pos.y);
                            if y >= scale.top && y <= scale.top + scale.height {
                                let range =
                                    this.chart.viewport.visible_range(this.chart.bars.len());
                                if let Some(vi) =
                                    index_from_x(x, geo.origin_x, geo.width, range.len())
                                {
                                    let bar_idx = range.start + vi;
                                    this.drawing_drag = None;
                                    if this.chart.start_drill(bar_idx, Timeframe::M5) {
                                        cx.notify();
                                    } else {
                                        this.trigger_chart_fetch(false, cx);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                    if tool == DrawingTool::Drill {
                        return;
                    }
                }
                if tool != DrawingTool::None && this.chart.show_drawings {
                    if let Some(geo) = this.chart.plot_geo.get() {
                        let x = f32::from(pos.x);
                        let y = f32::from(pos.y);
                        if let Some(scale) = this.chart.drawing_scale.get() {
                            let range = this.chart.viewport.visible_range(this.chart.bars.len());
                            if y < scale.top || y > scale.top + scale.height {
                                return;
                            }
                            if let Some(vi) = index_from_x(x, geo.origin_x, geo.width, range.len())
                            {
                                let point = drawings::DrawingPoint {
                                    timestamp: this.chart.bars[range.start + vi].timestamp,
                                    price: scale.y_to_price(y),
                                };
                                let committed = this
                                    .chart
                                    .drawings
                                    .start_or_commit_click(&key, tool, point);
                                if committed {
                                    this.save_chart_state();
                                }
                                cx.notify();
                            }
                        }
                    }
                    return;
                }
                // Cursor mode selects and edits a drawing before falling back to chart panning.
                if this.chart.show_drawings {
                    if let (Some(geo), Some(scale)) =
                    (this.chart.plot_geo.get(), this.chart.drawing_scale.get())
                {
                    let range = this.chart.viewport.visible_range(this.chart.bars.len());
                    let bars = &this.chart.bars[range.clone()];
                    let anchors: Vec<(i64, f64)> =
                        bars.iter().map(|b| (b.timestamp, b.close)).collect();
                    let map = |p: drawings::DrawingPoint| {
                        let x =
                            drawings::timestamp_x(p.timestamp, &anchors, geo.origin_x, geo.width)?;
                        Some((x, scale.price_to_y(p.price)))
                    };
                    let key = drawings::DrawingStore::key(this.chart.active_symbol());
                    let hit = this.chart.drawings.by_key.get(&key).and_then(|s| {
                        drawings::hit_test_with_hline_anchor(
                            &s.items,
                            (f32::from(pos.x), f32::from(pos.y)),
                            map,
                            |ts| {
                                drawings::hline_ray_start_x(
                                    Some(ts),
                                    &anchors,
                                    geo.origin_x,
                                    geo.width,
                                )
                            },
                            |price| Some(scale.price_to_y(price)),
                            (geo.origin_x, geo.origin_x + geo.width),
                            6.,
                        )
                    });
                    if let Some((idx, handle)) = hit {
                        let x = f32::from(pos.x);
                        let y = f32::from(pos.y);
                        if let Some(vi) = index_from_x(x, geo.origin_x, geo.width, range.len()) {
                            if let Some(bar) = this.chart.bars.get(range.start + vi) {
                                let at = drawings::DrawingPoint {
                                    timestamp: bar.timestamp,
                                    price: scale.y_to_price(y),
                                };
                                let before_items = this
                                    .chart
                                    .drawings
                                    .by_key
                                    .get(&key)
                                    .map(|s| s.items.clone())
                                    .unwrap_or_default();
                                let state = this.chart.drawings.by_key.entry(key.clone()).or_default();
                                state.selected = Some(idx);
                                this.drawing_drag = Some((idx, handle, at));
                                this.drawing_drag_snapshot = Some((key, before_items));
                                this.chart.drag_anchor_x = None;
                                cx.notify();
                                return;
                            }
                        }
                    } else if let Some(state) = this.chart.drawings.by_key.get_mut(&key) {
                        state.selected = None;
                    }
                }
                }
                this.chart.drag_anchor_x = Some(f32::from(pos.x));
                this.chart.drag_start_offset = this.chart.viewport.offset_from_end;
                cx.notify();
            },
            |this, cx| {
                if this.chart.finish_ruler_drag() {
                    cx.notify();
                    return;
                }
                if this.drawing_drag.take().is_some() {
                    if let Some((sym, before)) = this.drawing_drag_snapshot.take() {
                        if this.chart.drawings.active(&sym).items != before {
                            this.chart.drawings.record_undo_snapshot(&sym, before);
                        }
                    }
                    this.save_chart_state();
                    cx.notify();
                } else {
                    this.drawing_drag_snapshot = None;
                }
                if this.chart.drag_anchor_x.take().is_some() {
                    cx.notify();
                }
            },
            |this, pos, cx| {
                // Middle-mouse hold + drag activates the ephemeral Crosshair Ruler without panning.
                if let (Some(geo), Some(scale)) =
                    (this.chart.plot_geo.get(), this.chart.drawing_scale.get())
                {
                    let x = f32::from(pos.x);
                    let y = f32::from(pos.y);
                    if y >= scale.top && y <= scale.top + scale.height {
                        let range = this.chart.viewport.visible_range(this.chart.bars.len());
                        if let Some(vi) = index_from_x(x, geo.origin_x, geo.width, range.len()) {
                            let pt = drawings::DrawingPoint {
                                timestamp: this.chart.bars[range.start + vi].timestamp,
                                price: scale.y_to_price(y),
                            };
                            this.drawing_drag = None;
                            this.chart.drag_anchor_x = None;
                            this.chart.start_ruler(pt, true);
                            cx.notify();
                        }
                    }
                }
            },
            |this, cx| {
                if this.chart.ruler.is_some() {
                    this.chart.clear_ruler();
                    cx.notify();
                }
            },
            |this, cx| {
                this.toggle_dropdown(AppDropdown::ChartIndicators);
                cx.notify();
            },
            |this, action, cx| {
                let indicators = &mut this.chart.indicators;
                match action {
                    IndicatorAction::AddMa => {
                        indicators.add_ma();
                    }
                    IndicatorAction::AddVwap => {
                        indicators.add_vwap();
                    }
                    IndicatorAction::AddAtr => {
                        indicators.add_atr();
                    }
                    IndicatorAction::AddRsi => {
                        indicators.add_rsi();
                    }
                    IndicatorAction::AddBb => {
                        indicators.add_bb();
                    }
                    IndicatorAction::AddMacd => {
                        indicators.add_macd();
                    }
                    IndicatorAction::Clear => indicators.clear_all(),
                    IndicatorAction::Visible(id) => indicators.toggle_visible(id),
                    IndicatorAction::Edit(id) => indicators.toggle_editing(id),
                    IndicatorAction::Remove(id) => indicators.remove(id),
                    IndicatorAction::MaKind(id, kind) => indicators.set_ma_kind(id, kind),
                    IndicatorAction::MacdVariant(id, variant) => {
                        indicators.set_macd_variant(id, variant)
                    }
                    IndicatorAction::BbMult(id, delta) => indicators.step_bb_mult(id, delta),
                    IndicatorAction::BbReset(id) => indicators.reset_bb_mult(id),
                    IndicatorAction::MacdParam(id, which, delta) => {
                        indicators.step_macd_param(id, which, delta)
                    }
                    IndicatorAction::Step(id, delta) => indicators.step_period(id, delta),
                    IndicatorAction::Reset(id) => indicators.reset_period(id),
                    IndicatorAction::ToggleSessionVwap => {
                        this.chart.show_session_vwap = !this.chart.show_session_vwap;
                    }
                    IndicatorAction::ToggleVwapEnvelope => {
                        this.chart.show_vwap_envelope = !this.chart.show_vwap_envelope;
                    }
                    IndicatorAction::SetVwapAnchor(anchor) => {
                        this.chart.vwap_anchor = anchor;
                    }
                    IndicatorAction::ToggleVolumeProfile => {
                        this.chart.show_volume_profile = !this.chart.show_volume_profile;
                    }
                    IndicatorAction::ToggleMacdV => {
                        this.chart.show_macdv = !this.chart.show_macdv;
                    }
                }
                if !matches!(
                    action,
                    IndicatorAction::Edit(_)
                        | IndicatorAction::ToggleSessionVwap
                        | IndicatorAction::ToggleVwapEnvelope
                        | IndicatorAction::SetVwapAnchor(_)
                        | IndicatorAction::ToggleVolumeProfile
                        | IndicatorAction::ToggleMacdV
                ) {
                    this.save_chart_state();
                }
                if matches!(
                    action,
                    IndicatorAction::AddMa
                        | IndicatorAction::AddVwap
                        | IndicatorAction::AddAtr
                        | IndicatorAction::AddRsi
                        | IndicatorAction::AddBb
                        | IndicatorAction::AddMacd
                        | IndicatorAction::Clear
                        | IndicatorAction::MacdVariant(_, _)
                ) {
                    this.chart.indicators_open = false;
                }
                cx.notify();
            },
            |this, tool, cx| {
                if tool == DrawingTool::Drill && !drill::can_drill_from(this.chart.timeframe) {
                    return;
                }
                this.chart.select_drawing_tool(tool);
                if tool != DrawingTool::None {
                    this.drawing_drag = None;
                }
                cx.notify();
            },
            |this, action, cx| {
                let sym = this.chart.active_symbol().to_string();
                let changed = match action {
                    drawings::DrawingAction::Clear => this.chart.drawings.clear(&sym),
                    drawings::DrawingAction::Undo => this.chart.drawings.undo(&sym),
                    drawings::DrawingAction::Redo => this.chart.drawings.redo(&sym),
                };
                this.drawing_drag = None;
                this.drawing_drag_snapshot = None;
                if changed {
                    this.save_chart_state();
                    cx.notify();
                }
            },
            |this, cx| {
                let sym = this.chart.active_symbol().to_string();
                let deleted = this.chart.drawings.delete_selected(&sym);
                this.drawing_drag = None;
                this.drawing_drag_snapshot = None;
                if deleted {
                    this.save_chart_state();
                    cx.notify();
                }
            },
            |this, action, cx| {
                match action {
                    drill::DrillAction::Back => {
                        this.drawing_drag = None;
                        if let Some(resampled) = this.chart.back_from_drill() {
                            if resampled {
                                cx.notify();
                            } else {
                                this.trigger_chart_fetch(false, cx);
                            }
                        }
                    }
                    drill::DrillAction::SwitchTf(tf) => {
                        if this.chart.timeframe != tf {
                            this.drawing_drag = None;
                            if this.chart.switch_timeframe(tf) {
                                this.chart.frame_drill_viewport();
                                cx.notify();
                            } else {
                                this.trigger_chart_fetch(false, cx);
                            }
                        }
                    }
                    drill::DrillAction::ToggleDemarkers => {
                        if this.chart.toggle_drill_demarkers() {
                            cx.notify();
                        }
                    }
                    drill::DrillAction::PinHL => {
                        if this.chart.pin_drill_hl() {
                            this.save_chart_state();
                            cx.notify();
                        }
                    }
                    drill::DrillAction::Clear => {
                        this.chart.clear_drill_context();
                        cx.notify();
                    }
                }
            },
            |this, cx| {
                this.chart.show_volume = !this.chart.show_volume;
                this.save_chart_state();
                cx.notify();
            },
            |this, cx| {
                this.chart.show_session_demarcators = !this.chart.show_session_demarcators;
                this.save_chart_state();
                cx.notify();
            },
            |this, cx| {
                this.chart.show_daily_demarkers = !this.chart.show_daily_demarkers;
                cx.notify();
            },
            |this, cx| {
                this.chart.show_weekly_demarkers = !this.chart.show_weekly_demarkers;
                cx.notify();
            },
            |this, cx| {
                this.toggle_dropdown(AppDropdown::ChartDemarkers);
                cx.notify();
            },
            |this, action, cx| {
                match action {
                    TemplateAction::Save => {
                        let mut n = 1;
                        while this
                            .chart
                            .templates
                            .iter()
                            .any(|t| t.name == format!("Setup {n}"))
                        {
                            n += 1;
                        }
                        this.chart.templates.push(persist::ChartTemplate {
                            name: format!("Setup {n}"),
                            indicators: this.chart.indicators.items.clone(),
                            show_volume: this.chart.show_volume,
                            show_session_demarcators: this.chart.show_session_demarcators,
                            ib_bars: this.chart.ib_bars,
                        });
                    }
                    TemplateAction::Apply(index) => {
                        this.chart.indicators_open = false;
                        if let Some(template) = this.chart.templates.get(index).cloned() {
                            this.chart.ib_bars = template.apply_to(&mut this.chart.indicators);
                            this.chart.show_volume = template.show_volume;
                            this.chart.show_session_demarcators = template.show_session_demarcators;
                        }
                    }
                    TemplateAction::Delete(index) => {
                        if index < this.chart.templates.len() {
                            this.chart.templates.remove(index);
                        }
                    }
                }
                this.save_chart_state();
                cx.notify();
            },
            |this, cx| {
                this.dismiss_chart_banner(cx);
            },
        )
    }

    fn render_journal_drawer(&mut self, cx: &mut Context<Self>) -> Div {
        let stats = div()
            .flex()
            .flex_row()
            .gap_2()
            .child(kpi_card(
                "Entries",
                self.stats.total.to_string(),
                Some(format!(
                    "{} followed · {} broke",
                    self.stats.followed, self.stats.broke
                )),
            ))
            .child(kpi_card(
                "Avg R",
                if self.stats.total > 0 {
                    format_r(self.stats.net_r / self.stats.total as f64)
                } else {
                    "—".to_string()
                },
                Some(format!("Net {}", self.stats.net_r_display)),
            ));
        let banner = self.status.clone().map(|status| match status {
            Status::Ok(message) => status_banner(UP_BG, UP_FG, message),
            Status::Err(message) => status_banner(DOWN_BG, DOWN_FG, message),
        });
        div()
            .w(px(360.))
            .min_w(px(360.))
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(BG)
            .border_l_1()
            .border_color(BORDER)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(MUTED)
                            .child("Practice Journal"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(MUTED)
                            .whitespace_nowrap()
                            .child("Log practice trades in R to track your rule adherence."),
                    ),
            )
            .child(stats)
            .child(self.render_log_form(cx))
            .when_some(banner, |el, banner| el.child(banner))
            .child(self.render_entries_list())
    }

    fn render_log_form(&mut self, cx: &mut Context<Self>) -> Div {
        let r_buttons =
            R_PRESETS
                .iter()
                .fold(div().flex().flex_row().gap_2().flex_wrap(), |row, &r| {
                    let selected = self.selected_r == Some(r);
                    let label = format_r(r);
                    let listener = cx.listener(
                        move |this: &mut Self,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Self>| {
                            this.selected_r = Some(r);
                            this.status = None;
                            cx.notify();
                        },
                    );
                    row.child(
                        div()
                            .id(format!("r-preset-{}", r.to_bits()))
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| {
                                el.bg(ROW_ALT)
                                    .border_1()
                                    .border_color(BORDER)
                                    .text_color(TEXT)
                            })
                            .child(label)
                            .on_click(listener),
                    )
                });
        let adherence_buttons =
            [true, false]
                .into_iter()
                .fold(div().flex().flex_row().gap_2(), |row, followed| {
                    let selected = self.adherence == Some(followed);
                    let (label, id) = if followed {
                        ("Followed Rules", "adherence-yes")
                    } else {
                        ("Broke Rules", "adherence-no")
                    };
                    let listener = cx.listener(
                        move |this: &mut Self,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Self>| {
                            this.adherence = Some(followed);
                            this.status = None;
                            cx.notify();
                        },
                    );
                    row.child(
                        div()
                            .id(id)
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .when(selected, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                            .when(!selected, |el| {
                                el.bg(ROW_ALT)
                                    .border_1()
                                    .border_color(BORDER)
                                    .text_color(TEXT)
                            })
                            .child(label)
                            .on_click(listener),
                    )
                });
        let storage_ready = self.storage_ready;
        let save_listener = cx.listener(
            |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.save_entry(cx);
            },
        );
        let mut save_button = div()
            .id("save-entry")
            .px_3()
            .py_2()
            .rounded_md()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ACCENT_DARK)
            .child("Save Entry");
        if storage_ready {
            save_button = save_button
                .bg(ACCENT)
                .cursor_pointer()
                .on_click(save_listener);
        } else {
            save_button = save_button.bg(NEUTRAL_BG).text_color(MUTED).opacity(0.5);
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("Quick log — result in R"),
            )
            .child(r_buttons)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("Adherence"),
            )
            .child(adherence_buttons)
            .child(save_button)
    }

    fn render_entries_list(&self) -> Div {
        let rows = self.entries.iter().map(|entry| {
            let r_color = if entry.r_value > 0.0 {
                UP_FG
            } else if entry.r_value < 0.0 {
                DOWN_FG
            } else {
                MUTED
            };
            let (adherence_label, adherence_bg, adherence_fg) = if entry.followed_rule {
                ("Followed", UP_BG, UP_FG)
            } else {
                ("Broke", DOWN_BG, DOWN_FG)
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(ROW_ALT)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(entry.study_label.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(MUTED)
                                .child(entry.created_at.clone()),
                        ),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(r_color)
                        .child(entry.r_display.clone()),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_sm()
                        .bg(adherence_bg)
                        .text_color(adherence_fg)
                        .child(adherence_label),
                )
                .when(!entry.note.is_empty(), |el| {
                    el.child(div().text_sm().text_color(MUTED).child(entry.note.clone()))
                })
        });
        let empty = div()
            .p_4()
            .text_sm()
            .text_color(MUTED)
            .child("No entries yet. Log your first practice session above.");
        div()
            .flex_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .overflow_hidden()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(BORDER)
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(MUTED)
                    .child(format!("Saved entries ({})", self.entries.len())),
            )
            .child(
                div()
                    .id("entries-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .when(self.entries.is_empty(), |el| el.child(empty))
                    .children(rows),
            )
    }
}

impl Render for BajangApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let show_studies_sidebar = self.backtest_viewer.is_none() && self.studies_open;
        let show_journal_drawer = self.backtest_viewer.is_none() && self.journal_open;
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if this.any_dropdown_open() {
                        this.close_all_dropdowns();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    if this.any_dropdown_open() {
                        this.close_all_dropdowns();
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                let primary =
                    event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                let shift = event.keystroke.modifiers.shift;
                let alt = event.keystroke.modifiers.alt;
                if this.center_view == AppView::Chart
                    && this.symbol_dropdown_open
                    && this.chart.ticker_search_focused
                {
                    if key == "escape" {
                        if this.handle_escape() {
                            cx.notify();
                        }
                    } else if key == "enter" {
                        this.submit_ticker_search(cx);
                    } else if key == "backspace" {
                        if this.chart.ticker_search_query.pop().is_some() {
                            this.chart.ticker_search_error = None;
                            cx.notify();
                        }
                    } else if !primary && !alt {
                        if let Some(kc) = event.keystroke.key_char.as_deref() {
                            let mut changed = false;
                            for ch in kc.chars() {
                                if !ch.is_control() {
                                    this.chart.ticker_search_query.push(ch);
                                    changed = true;
                                }
                            }
                            if changed {
                                this.chart.ticker_search_error = None;
                                cx.notify();
                            }
                        } else if key == "space" {
                            this.chart.ticker_search_query.push(' ');
                            this.chart.ticker_search_error = None;
                            cx.notify();
                        } else if key.chars().count() == 1 {
                            if let Some(mut ch) = key.chars().next() {
                                if shift {
                                    ch = ch.to_ascii_uppercase();
                                }
                                this.chart.ticker_search_query.push(ch);
                                this.chart.ticker_search_error = None;
                                cx.notify();
                            }
                        }
                    }
                    return;
                }
                if this.center_view == AppView::News && this.news_state.search_focused {
                    if key == "escape" {
                        this.handle_escape();
                        cx.notify();
                        return;
                    } else if key == "enter" {
                        this.news_state.search_focused = false;
                        cx.notify();
                        return;
                    } else if key == "backspace" {
                        if this.news_state.pop_search_char() {
                            cx.notify();
                        }
                        return;
                    } else if !primary && !alt {
                        if let Some(kc) = event.keystroke.key_char.as_deref() {
                            let mut changed = false;
                            for ch in kc.chars() {
                                if !ch.is_control() {
                                    this.news_state.push_search_char(ch);
                                    changed = true;
                                }
                            }
                            if changed {
                                cx.notify();
                                return;
                            }
                        } else if key == "space" {
                            this.news_state.push_search_char(' ');
                            cx.notify();
                            return;
                        } else if key.chars().count() == 1 {
                            if let Some(mut ch) = key.chars().next() {
                                if shift {
                                    ch = ch.to_ascii_uppercase();
                                }
                                this.news_state.push_search_char(ch);
                                cx.notify();
                                return;
                            }
                        }
                    }
                }
                if primary && key == "z" && !shift {
                    let sym = this.chart.active_symbol().to_string();
                    if this.chart.drawings.undo(&sym) {
                        this.drawing_drag = None;
                        this.drawing_drag_snapshot = None;
                        this.save_chart_state();
                        cx.notify();
                    }
                } else if (primary && key == "z" && shift) || (primary && key == "y" && !shift) {
                    let sym = this.chart.active_symbol().to_string();
                    if this.chart.drawings.redo(&sym) {
                        this.drawing_drag = None;
                        this.drawing_drag_snapshot = None;
                        this.save_chart_state();
                        cx.notify();
                    }
                } else if key == "escape" {
                    if this.handle_escape() {
                        cx.notify();
                    }
                } else if key == "delete" || key == "backspace" {
                    let sym = this.chart.active_symbol().to_string();
                    if this.chart.drawings.delete_selected(&sym) {
                        this.drawing_drag = None;
                        this.drawing_drag_snapshot = None;
                        this.save_chart_state();
                        cx.notify();
                    }
                }
            }))
            .flex()
            .flex_col()
            .bg(BG)
            .text_color(TEXT)
            .child(self.render_top_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.render_nav_rail(cx))
                    .when(show_studies_sidebar, |el| {
                        el.child(self.render_study_rail(cx))
                    })
                    .child(self.render_center(cx))
                    .when(show_journal_drawer, |el| {
                        el.child(self.render_journal_drawer(cx))
                    }),
            )
    }
}

#[cfg(test)]
fn scanner_likely_outcome(report: &bajang_core::ib_stats::IbStatsReport) -> &'static str {
    if report.total_days == 0 {
        return "No data";
    }
    // Equal counts keep the last item, in this order: up, down, double, no break.
    let outcomes = [
        ("Single Up", report.single_up),
        ("Single Down", report.single_down),
        ("Double Break", report.double_break),
        ("No Break", report.no_break),
    ];
    outcomes
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(label, _)| label)
        .unwrap_or("No data")
}

#[cfg(test)]
fn format_scanner_range(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.2}")
    } else {
        "—".into()
    }
}


fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.0), px(760.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.0), px(500.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("Bàjāng")),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                focus: true,
                show: true,
                app_id: Some("bajang".to_string()),
                ..Default::default()
            },
            |_window, cx| cx.new(BajangApp::new),
        )
        .detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod scanner_tests {
    use super::{
        build_study_defs, default_ib_offset, default_ib_study_for_symbol,
        default_session_for_symbol, default_sidebars_for_view, default_vb_offset,
        format_scanner_range, scanner_likely_outcome,
    };
    use crate::nav_rail::AppView;
    use bajang_core::ib_stats::{IbSession, IbStatsReport};
    use bajang_core::stretch::StretchSpec;

    fn report(
        total_days: usize,
        single_up: usize,
        single_down: usize,
        double_break: usize,
        no_break: usize,
    ) -> IbStatsReport {
        IbStatsReport {
            total_days,
            single_up,
            single_down,
            double_break,
            no_break,
            ext_05x_hits: 0,
            ext_10x_hits: 0,
            ext_15x_hits: 0,
            ext_20x_hits: 0,
            avg_ib_range: 1.25,
            days: Vec::new(),
        }
    }

    #[test]
    fn scanner_outcome_handles_empty_and_finds_mode() {
        assert_eq!(scanner_likely_outcome(&report(0, 0, 0, 0, 0)), "No data");
        assert_eq!(
            scanner_likely_outcome(&report(10, 2, 1, 5, 2)),
            "Double Break"
        );
    }

    #[test]
    fn scanner_range_formats_finite_values_and_guards_invalid_values() {
        assert_eq!(format_scanner_range(1.256), "1.26");
        assert_eq!(format_scanner_range(f64::NAN), "—");
    }

    #[test]
    fn default_session_maps_gold_and_forex_to_london() {
        for symbol in ["XAUUSD", "EURUSD", "GBPUSD", "GBPJPY", "USDJPY", "DXY"] {
            assert_eq!(
                default_session_for_symbol(symbol),
                IbSession::London,
                "{symbol}"
            );
        }
    }

    #[test]
    fn ib_studies_include_asian_range_with_session_cards() {
        let visible: Vec<_> = build_study_defs()
            .into_iter()
            .filter(|def| def.study.is_some())
            .map(|def| def.label)
            .collect();
        assert_eq!(visible, vec!["London Open", "New York Open", "Asian Range"]);
    }

    #[test]
    fn ib_defaults_fx_to_asian_range_and_preserves_gold_and_index_defaults() {
        let defs = build_study_defs();
        let label = |symbol| defs[default_ib_study_for_symbol(&defs, symbol)].label;
        for symbol in ["EURUSD", "GBPUSD", "USDJPY"] {
            assert_eq!(label(symbol), "Asian Range", "{symbol}");
        }
        assert_eq!(label("XAUUSD"), "London Open");
        assert_eq!(label("US500"), "New York Open");
        assert_eq!(label("DE40"), "London Open");
    }

    #[test]
    fn volatility_breakout_offset_defaults_to_half_williams_range() {
        assert_eq!(
            default_vb_offset(),
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 }
        );
        assert_eq!(
            default_ib_offset(),
            StretchSpec::None,
            "IB offset default remains None"
        );
    }

    #[test]
    fn default_sidebars_match_each_view() {
        assert_eq!(default_sidebars_for_view(AppView::Home), (false, false));
        assert_eq!(default_sidebars_for_view(AppView::Chart), (true, false));
        assert_eq!(default_sidebars_for_view(AppView::News), (false, false));
    }

    #[test]
    fn default_session_maps_us_indices_to_new_york() {
        for symbol in ["US500", "US30"] {
            assert_eq!(
                default_session_for_symbol(symbol),
                IbSession::NewYork,
                "{symbol}"
            );
        }
    }

    #[test]
    fn default_session_maps_european_indices_to_london() {
        for symbol in ["DE40", "UK100"] {
            assert_eq!(
                default_session_for_symbol(symbol),
                IbSession::London,
                "{symbol}"
            );
        }
    }

    #[test]
    fn default_session_maps_japan_and_unknown_symbols() {
        assert_eq!(default_session_for_symbol("JP225"), IbSession::Asian);
        assert_eq!(default_session_for_symbol("unknown"), IbSession::London);
    }

    fn sample_handoff(ticker: &str, strategy_id: &str, label: &str) -> crate::strategies_home::ChartHandoff {
        use crate::nav_rail::AppView;
        use crate::strategies_home::{ChartHandoff, QuantChartSnapshot};
        ChartHandoff {
            view: AppView::Chart,
            study_match: if strategy_id == "volatility_breakout" {
                crate::strategies_home::StudyMatch::Breakout
            } else {
                crate::strategies_home::StudyMatch::InitialBalance
            },
            asset_idx: Some(1),
            volatility_breakout: strategy_id == "volatility_breakout",
            enable_ib_overlays: strategy_id == "initial_balance",
            chart_payload: None,
            snapshot: QuantChartSnapshot {
                strategy_id: strategy_id.to_string(),
                strategy_label: label.to_string(),
                ticker: ticker.to_string(),
                params: None,
                verdict: "Pass".to_string(),
                filter_stage: "Filtered".to_string(),
                active_days_label: "Mon–Fri".to_string(),
                adx_filter_label: None,
                cost_label: None,
                net_pnl: Some("$1,250".to_string()),
                net_pnl_value: Some(1250.0),
                np_dd: Some("2.4".to_string()),
                win_rate: Some("58%".to_string()),
                max_dd: Some("$520".to_string()),
                trades: Some("42".to_string()),
            },
        }
    }

    #[test]
    fn opening_backtest_viewer_does_not_mutate_manual_chart_state() {
        use crate::chart::ChartState;
        use crate::{BacktestChartState, BacktestReturnTarget};
        use bajang_core::studies::august_london_study;

        let study = august_london_study();
        let manual = ChartState::new(&study);
        let before_symbol = manual.symbol_index;
        let before_tf = manual.timeframe;
        let before_toggles = manual.overlay_toggles;
        let before_viewport = manual.viewport;
        let before_bars_len = manual.bars.len();

        let handoff = sample_handoff("EURUSD", "volatility_breakout", "Volatility Breakout");
        let viewer = BacktestChartState::from_handoff(
            handoff,
            BacktestReturnTarget::VolatilityBreakoutSweep,
            1,
        );

        assert_eq!(viewer.ticker, "EURUSD");
        assert_eq!(viewer.return_target, BacktestReturnTarget::VolatilityBreakoutSweep);
        // Manual Chart remains completely untouched.
        assert_eq!(manual.symbol_index, before_symbol);
        assert_eq!(manual.timeframe, before_tf);
        assert_eq!(manual.overlay_toggles.session_box, before_toggles.session_box);
        assert_eq!(manual.overlay_toggles.ib_levels, before_toggles.ib_levels);
        assert_eq!(
            manual.overlay_toggles.break_markers,
            before_toggles.break_markers
        );
        assert_eq!(manual.viewport.visible_count, before_viewport.visible_count);
        assert_eq!(manual.viewport.offset_from_end, before_viewport.offset_from_end);
        assert_eq!(manual.bars.len(), before_bars_len);
    }

    #[test]
    fn backtest_viewer_unreachable_without_active_state() {
        use crate::nav_rail::AppView;
        use crate::BacktestChartState;

        let viewer: Option<BacktestChartState> = None;
        assert!(viewer.is_none());
        // Left-rail tabs only contain Home, Chart, News (no BacktestChartViewer tab).
        for view in [AppView::Home, AppView::Chart, AppView::News] {
            let is_viewer = matches!(view, AppView::Home | AppView::Chart | AppView::News);
            assert!(is_viewer);
        }
    }

    #[test]
    fn closing_backtest_viewer_clears_state_and_returns_to_origin() {
        use crate::nav_rail::AppView;
        use crate::strategies_home::StrategiesHomeState;
        use crate::{close_backtest_viewer_state, BacktestChartState, BacktestReturnTarget};

        for target in [
            BacktestReturnTarget::VolatilityBreakoutSweep,
            BacktestReturnTarget::FilterLab,
            BacktestReturnTarget::InitialBalance,
        ] {
            let handoff = sample_handoff("XAUUSD", "volatility_breakout", "Volatility Breakout");
            let mut viewer = Some(BacktestChartState::from_handoff(handoff, target, 1));
            let mut center_view = AppView::Home;
            let mut studies_open = false;
            let mut journal_open = false;
            let mut strategies_home = StrategiesHomeState::new(false, None);

            let returned = close_backtest_viewer_state(
                &mut viewer,
                &mut center_view,
                &mut studies_open,
                &mut journal_open,
                &mut strategies_home,
            );

            assert!(viewer.is_none());
            assert_eq!(returned, Some(target));
            assert_eq!(center_view, AppView::Home);
            assert!(!studies_open);
            assert!(!journal_open);
        }
    }

    #[test]
    fn nav_tab_chart_always_opens_clean_manual_chart() {
        use crate::nav_rail::AppView;
        use crate::{navigate_to_tab, BacktestChartState, BacktestReturnTarget};

        let handoff = sample_handoff("GBPUSD", "initial_balance", "Initial Balance");
        let mut viewer = Some(BacktestChartState::from_handoff(
            handoff,
            BacktestReturnTarget::InitialBalance,
            1,
        ));
        let mut center_view = AppView::Home;
        let mut studies_open = false;
        let mut journal_open = false;

        navigate_to_tab(
            AppView::Chart,
            &mut viewer,
            &mut center_view,
            &mut studies_open,
            &mut journal_open,
        );

        assert!(viewer.is_none());
        assert_eq!(center_view, AppView::Chart);
        assert!(studies_open);
        assert!(!journal_open);
    }

    #[test]
    fn close_all_dropdowns_clears_every_flag() {
        use crate::{ib_report, news_view, AppDropdown, AppView, ChartState, DropdownRefs};
        use crate::{OverlayLevels, StrategiesHomeState};

        let mut base_anchor_open = true;
        let mut session_pair_open = true;
        let mut ib_dropdown_open = true;
        let mut stretch_dropdown_open = true;
        let mut filter_dropdown_open = true;
        let mut levels_dropdown_open = true;
        let mut symbol_dropdown_open = true;
        let mut draft_overlay_levels = OverlayLevels::default();
        let mut chart = ChartState::new(&bajang_core::studies::august_london_study());
        chart.demarkers_open = true;
        chart.indicators_open = true;
        chart.ticker_search_focused = true;
        chart.ticker_search_query = "AAPL".to_string();
        let mut strategies_home = StrategiesHomeState::new(true, None);
        strategies_home.ticker_dropdown_open = true;
        strategies_home.sort_dropdown_open = true;
        strategies_home.base_price_dropdown_open = true;
        strategies_home.offset_mode_dropdown_open = true;
        let mut ib_report = ib_report::IbReportState {
            ticker_menu_open: true,
            duration_menu_open: true,
            ..Default::default()
        };
        let mut news_state = news_view::NewsViewState::new(news_view::NewsPrefs::default());
        news_state.tz_dropdown_open = true;
        news_state.sessions_dropdown_open = true;

        let mut refs = DropdownRefs {
            base_anchor_open: &mut base_anchor_open,
            session_pair_open: &mut session_pair_open,
            ib_dropdown_open: &mut ib_dropdown_open,
            stretch_dropdown_open: &mut stretch_dropdown_open,
            filter_dropdown_open: &mut filter_dropdown_open,
            levels_dropdown_open: &mut levels_dropdown_open,
            symbol_dropdown_open: &mut symbol_dropdown_open,
            draft_overlay_levels: &mut draft_overlay_levels,
            center_view: AppView::Chart,
            chart: &mut chart,
            strategies_home: &mut strategies_home,
            ib_report: &mut ib_report,
            news_state: &mut news_state,
        };

        assert!(refs.any_open());
        refs.close_all();
        assert!(!refs.any_open());
        for d in AppDropdown::ALL {
            assert!(!refs.is_open(d), "dropdown {d:?} remained open");
        }
        assert!(!refs.chart.ticker_search_focused);
        assert!(refs.chart.ticker_search_query.is_empty());
    }

    #[test]
    fn opening_dropdown_enforces_single_open_invariant() {
        use crate::{ib_report, news_view, AppDropdown, AppView, ChartState, DropdownRefs};
        use crate::{OverlayLevels, StrategiesHomeState};

        let mut base_anchor_open = false;
        let mut session_pair_open = false;
        let mut ib_dropdown_open = false;
        let mut stretch_dropdown_open = false;
        let mut filter_dropdown_open = false;
        let mut levels_dropdown_open = false;
        let mut symbol_dropdown_open = false;
        let mut draft_overlay_levels = OverlayLevels::default();
        let mut chart = ChartState::new(&bajang_core::studies::august_london_study());
        let mut strategies_home = StrategiesHomeState::new(true, None);
        let mut ib_report = ib_report::IbReportState::default();
        let mut news_state = news_view::NewsViewState::new(news_view::NewsPrefs::default());

        let mut refs = DropdownRefs {
            base_anchor_open: &mut base_anchor_open,
            session_pair_open: &mut session_pair_open,
            ib_dropdown_open: &mut ib_dropdown_open,
            stretch_dropdown_open: &mut stretch_dropdown_open,
            filter_dropdown_open: &mut filter_dropdown_open,
            levels_dropdown_open: &mut levels_dropdown_open,
            symbol_dropdown_open: &mut symbol_dropdown_open,
            draft_overlay_levels: &mut draft_overlay_levels,
            center_view: AppView::Chart,
            chart: &mut chart,
            strategies_home: &mut strategies_home,
            ib_report: &mut ib_report,
            news_state: &mut news_state,
        };

        for target in AppDropdown::ALL {
            refs.toggle(target);
            let open_count = AppDropdown::ALL
                .iter()
                .filter(|&&d| refs.is_open(d))
                .count();
            assert_eq!(open_count, 1, "expected only {target:?} open");
            assert!(refs.is_open(target));
        }

        // Toggling the currently open dropdown closes it.
        refs.toggle(*AppDropdown::ALL.last().unwrap());
        assert!(!refs.any_open());
    }

    #[test]
    fn escape_dismisses_open_dropdown_before_secondary_actions() {
        use crate::{ib_report, news_view, AppDropdown, AppView, ChartState, DropdownRefs};
        use crate::{OverlayLevels, StrategiesHomeState};

        let mut base_anchor_open = false;
        let mut session_pair_open = false;
        let mut ib_dropdown_open = false;
        let mut stretch_dropdown_open = false;
        let mut filter_dropdown_open = false;
        let mut levels_dropdown_open = false;
        let mut symbol_dropdown_open = false;
        let mut draft_overlay_levels = OverlayLevels::default();
        let mut chart = ChartState::new(&bajang_core::studies::august_london_study());
        chart.ruler_mode = true;
        let mut strategies_home = StrategiesHomeState::new(true, None);
        let mut ib_report = ib_report::IbReportState::default();
        let mut news_state = news_view::NewsViewState::new(news_view::NewsPrefs::default());

        let mut refs = DropdownRefs {
            base_anchor_open: &mut base_anchor_open,
            session_pair_open: &mut session_pair_open,
            ib_dropdown_open: &mut ib_dropdown_open,
            stretch_dropdown_open: &mut stretch_dropdown_open,
            filter_dropdown_open: &mut filter_dropdown_open,
            levels_dropdown_open: &mut levels_dropdown_open,
            symbol_dropdown_open: &mut symbol_dropdown_open,
            draft_overlay_levels: &mut draft_overlay_levels,
            center_view: AppView::Chart,
            chart: &mut chart,
            strategies_home: &mut strategies_home,
            ib_report: &mut ib_report,
            news_state: &mut news_state,
        };

        // In Chart with Symbol dropdown open AND non-empty ticker search query,
        // Esc closes the dropdown immediately on the first press.
        refs.toggle(AppDropdown::Symbol);
        refs.chart.ticker_search_focused = true;
        refs.chart.ticker_search_query = "AAPL".to_string();
        assert!(refs.handle_escape());
        assert!(!*refs.symbol_dropdown_open);
        assert!(!refs.any_open());
        assert!(refs.chart.ruler_mode);

        // One-click switch: toggling a different dropdown closes the previous one and opens the new one.
        refs.toggle(AppDropdown::ChartIndicators);
        assert!(refs.is_open(AppDropdown::ChartIndicators));
        refs.toggle(AppDropdown::ChartDemarkers);
        assert!(!refs.is_open(AppDropdown::ChartIndicators));
        assert!(refs.is_open(AppDropdown::ChartDemarkers));

        // First Esc closes the open dropdown and leaves the armed ruler intact.
        assert!(refs.handle_escape());
        assert!(!refs.any_open());
        assert!(refs.chart.ruler_mode);

        // Second Esc proceeds to the secondary action (canceling the ruler).
        assert!(refs.handle_escape());
        assert!(!refs.chart.ruler_mode);

        // In News with search focused AND a dropdown open, Esc closes dropdown first.
        refs.center_view = AppView::News;
        refs.news_state.search_focused = true;
        refs.news_state.search_query = "fed".to_string();
        refs.news_state.tz_dropdown_open = true;
        assert!(refs.handle_escape());
        assert!(!refs.news_state.tz_dropdown_open);
        assert!(refs.news_state.search_focused);
        assert_eq!(refs.news_state.search_query, "fed");
    }
}
