//! Open-core Home "Strategies & Reports" state machine, formatting helpers,
//! and pure `View on Chart` handoff logic.
//!
//! Uses `bajang_core::quant_sidecar::QuantSidecar` when installed; stays
//! cleanly offline with zero private dependencies when `bajang-quant` is absent.

use std::collections::{BTreeMap, BTreeSet};

use bajang_core::quant_contract::{
    ChartPayload, CostParams, EngineRequest, EngineResponse, StrategyDescriptor, StrategyRunResult,
};
use bajang_core::quant_sidecar::BIN_ENV_VAR;
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, Bounds, Div, FontWeight, PathBuilder, Rgba,
};
use serde_json::Value;

use crate::nav_rail::AppView;
use crate::theme::{
    ACCENT, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG, NEUTRAL_FG, ROW_ALT, TEXT, UP_BG,
    UP_FG, WARN_BG, WARN_FG,
};

/// Status message shown on Home when no `bajang-quant` binary is available.
pub const OFFLINE_TITLE: &str = "Quant engine not connected";

/// Actionable setup hint displayed under [`OFFLINE_TITLE`].
pub fn offline_hint() -> String {
    format!("Set {BIN_ENV_VAR} to your bajang-quant binary or place it on PATH.")
}

/// Normalize IB state terminology so the UI always says `Bullish IB` / `Bearish IB`.
pub fn normalize_ib_terminology(text: &str) -> String {
    text.replace("Green IB", "Bullish IB")
        .replace("Red IB", "Bearish IB")
        .replace("green ib", "Bullish IB")
        .replace("red ib", "Bearish IB")
}

/// Lifecycle state for loading strategy descriptors from `QuantSidecar`.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarLoadState {
    Offline,
    Idle,
    Loading,
    Ready(Vec<StrategyDescriptor>),
    Error(String),
}

/// Lifecycle state for running a report batch via `QuantSidecar::run_json`.
#[derive(Debug, Clone, PartialEq)]
pub enum RunState {
    Idle,
    Running,
    Done(Vec<StrategyRunResult>),
    Error(String),
}

/// Available ATR window presets for Volatility Breakout.
pub const ATR_WINDOWS: &[u32] = &[5, 10, 14, 20, 40];
/// Available Offset (k) presets for Volatility Breakout.
pub const OFFSET_K_VALUES: &[f64] = &[0.25, 0.5, 0.75, 1.0];
/// Available `Max Bars` presets when `ExitMode::MaxBars` is selected.
pub const MAX_BARS_OPTIONS: &[u32] = &[3, 5, 8, 10];
/// Trading weekday pills for `Volatility Breakout` matching `bajang-quant`'s
/// `weekday.num_days_from_monday()` numbering (`0=Mon .. 4=Fri`, `5=Sat`, `6=Sun`).
pub const WEEKDAYS: &[(u8, &str)] = &[
    (0, "Mon"),
    (1, "Tue"),
    (2, "Wed"),
    (3, "Thu"),
    (4, "Fri"),
];
/// Available IB duration presets (in bars) for Initial Balance.
pub const IB_BARS_OPTIONS: &[u32] = &[6, 12, 18];
/// Available stop presets (multiples of IB range R) for Initial Balance.
pub const STOP_R_OPTIONS: &[f64] = &[0.0, 0.25, 0.5];

/// 2-stage research workflow toggle for `Volatility Breakout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterStage {
    Unfiltered,
    Filtered,
}

impl FilterStage {
    pub const ALL: &'static [Self] = &[Self::Unfiltered, Self::Filtered];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unfiltered => "unfiltered",
            Self::Filtered => "filtered",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unfiltered => "Unfiltered",
            Self::Filtered => "Filtered",
        }
    }
}

/// Anchor price used to compute breakout entry thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BasePrice {
    SessionOpen,
    PrevClose,
    PrevHigh,
    PrevLow,
}

impl BasePrice {
    pub const ALL: &'static [Self] = &[
        Self::SessionOpen,
        Self::PrevClose,
        Self::PrevHigh,
        Self::PrevLow,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionOpen => "session_open",
            Self::PrevClose => "prev_close",
            Self::PrevHigh => "prev_high",
            Self::PrevLow => "prev_low",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SessionOpen => "Session Open",
            Self::PrevClose => "Prev Close",
            Self::PrevHigh => "Prev High",
            Self::PrevLow => "Prev Low",
        }
    }
}

/// Volatility offset calculation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetMode {
    Atr,
    PrevRange,
    Sheldon,
    Crabel,
}

impl OffsetMode {
    pub const ALL: &'static [Self] = &[Self::Atr, Self::PrevRange, Self::Sheldon, Self::Crabel];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Atr => "atr",
            Self::PrevRange => "prev_range",
            Self::Sheldon => "sheldon",
            Self::Crabel => "crabel",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Atr => "ATR",
            Self::PrevRange => "Prev Range",
            Self::Sheldon => "Sheldon",
            Self::Crabel => "Crabel",
        }
    }
}

/// Trade direction filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeDirection {
    Both,
    Long,
    Short,
}

impl TradeDirection {
    pub const ALL: &'static [Self] = &[Self::Both, Self::Long, Self::Short];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Long => "long",
            Self::Short => "short",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Both => "Both",
            Self::Long => "Long",
            Self::Short => "Short",
        }
    }
}

/// Exit timing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitMode {
    Eod,
    MaxBars,
}

impl ExitMode {
    pub const ALL: &'static [Self] = &[Self::Eod, Self::MaxBars];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eod => "eod",
            Self::MaxBars => "max_bars",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Eod => "EOD",
            Self::MaxBars => "Max Bars",
        }
    }
}

/// Entry mode for the Initial Balance strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbMode {
    Breakout,
    Reversal,
    Both,
}

impl IbMode {
    pub const ALL: &'static [Self] = &[Self::Breakout, Self::Reversal, Self::Both];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Breakout => "breakout",
            Self::Reversal => "reversal",
            Self::Both => "both",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Breakout => "Breakout",
            Self::Reversal => "Reversal",
            Self::Both => "Both",
        }
    }
}

/// Strategy parameters for `Volatility Breakout` (`Base Price` + `Offset`).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakoutParams {
    pub filter_stage: FilterStage,
    pub base_price: BasePrice,
    pub offset_mode: OffsetMode,
    pub atr_window: u32,
    pub k: f64,
    pub direction: TradeDirection,
    pub exit_mode: ExitMode,
    pub max_bars: u32,
    pub weekend_exit: bool,
    /// Enabled trading weekdays indexed by `weekday.num_days_from_monday()`
    /// (`0=Mon, 1=Tue, 2=Wed, 3=Thu, 4=Fri`). All 5 enabled by default.
    /// Only emitted when `filter_stage == FilterStage::Filtered`.
    pub enabled_dows: [bool; 5],
}

impl Default for BreakoutParams {
    fn default() -> Self {
        Self {
            filter_stage: FilterStage::Unfiltered,
            base_price: BasePrice::SessionOpen,
            offset_mode: OffsetMode::Atr,
            atr_window: 5,
            k: 0.25,
            direction: TradeDirection::Both,
            exit_mode: ExitMode::Eod,
            max_bars: 5,
            weekend_exit: false,
            enabled_dows: [true; 5],
        }
    }
}

impl BreakoutParams {
    /// Returns unchecked weekday indices in `bajang-quant` numbering (`0=Mon .. 4=Fri`).
    pub fn exclude_dows(&self) -> Vec<u8> {
        self.enabled_dows
            .iter()
            .enumerate()
            .filter_map(|(idx, enabled)| (!enabled).then_some(idx as u8))
            .collect()
    }

    /// Returns `true` when weekday `dow` (`0=Mon .. 4=Fri`) is enabled.
    pub fn is_dow_enabled(&self, dow: u8) -> bool {
        self.enabled_dows
            .get(dow as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Toggle weekday `dow` (`0=Mon .. 4=Fri`). Out-of-range values are ignored.
    pub fn toggle_dow(&mut self, dow: u8) {
        if let Some(slot) = self.enabled_dows.get_mut(dow as usize) {
            *slot = !*slot;
        }
    }

    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "filter_stage".to_string(),
            serde_json::json!(self.filter_stage.as_str()),
        );
        obj.insert(
            "base_price".to_string(),
            serde_json::json!(self.base_price.as_str()),
        );
        obj.insert(
            "offset_mode".to_string(),
            serde_json::json!(self.offset_mode.as_str()),
        );
        obj.insert("atr_window".to_string(), serde_json::json!(self.atr_window));
        obj.insert("k".to_string(), serde_json::json!(self.k));
        obj.insert(
            "direction".to_string(),
            serde_json::json!(self.direction.as_str()),
        );
        obj.insert(
            "exit_mode".to_string(),
            serde_json::json!(self.exit_mode.as_str()),
        );
        if self.exit_mode == ExitMode::MaxBars {
            obj.insert("max_bars".to_string(), serde_json::json!(self.max_bars));
        }
        obj.insert(
            "weekend_exit".to_string(),
            serde_json::json!(self.weekend_exit),
        );
        if self.filter_stage == FilterStage::Filtered {
            let excluded = self.exclude_dows();
            if !excluded.is_empty() {
                obj.insert("exclude_dows".to_string(), serde_json::json!(excluded));
            }
        }
        Value::Object(obj)
    }
}

/// Strategy parameters for `Initial Balance` (breakouts & reversals, Bullish IB / Bearish IB).
#[derive(Debug, Clone, PartialEq)]
pub struct IbParams {
    pub ib_mode: IbMode,
    pub ib_bars: u32,
    pub stop_r: f64,
}

impl Default for IbParams {
    fn default() -> Self {
        Self {
            ib_mode: IbMode::Both,
            ib_bars: 12,
            stop_r: 0.25,
        }
    }
}

impl IbParams {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "ib_mode": self.ib_mode.as_str(),
            "ib_bars": self.ib_bars,
            "stop_r": self.stop_r,
        })
    }
}

/// Format an `Offset (k)` value for compact pill labels.
pub fn format_k_pill(k: f64) -> String {
    if (k - 0.5).abs() < f64::EPSILON {
        "0.5".to_string()
    } else if (k - 1.0).abs() < f64::EPSILON {
        "1.0".to_string()
    } else {
        format!("{k:.2}")
    }
}

/// Format a `Stop (×R)` value for compact pill labels.
pub fn format_stop_r_pill(stop_r: f64) -> String {
    if stop_r.abs() < f64::EPSILON {
        "0".to_string()
    } else if (stop_r - 0.5).abs() < f64::EPSILON {
        "0.5".to_string()
    } else {
        format!("{stop_r:.2}")
    }
}

/// Pure UI-agnostic state for the Home "Strategies & Reports" view.
#[derive(Debug, Clone)]
pub struct StrategiesHomeState {
    pub sidecar_available: bool,
    pub strategies: SidecarLoadState,
    pub selected_strategies: BTreeSet<String>,
    pub selected_tickers: BTreeSet<String>,
    pub breakout_params: BreakoutParams,
    pub ib_params: IbParams,
    pub run_state: RunState,
    pub last_schema_version: Option<String>,
}

impl StrategiesHomeState {
    pub fn new(sidecar_available: bool, default_ticker: Option<&str>) -> Self {
        let mut selected_tickers = BTreeSet::new();
        if let Some(ticker) = default_ticker {
            selected_tickers.insert(ticker.to_string());
        }
        Self {
            sidecar_available,
            strategies: if sidecar_available {
                SidecarLoadState::Idle
            } else {
                SidecarLoadState::Offline
            },
            selected_strategies: BTreeSet::new(),
            selected_tickers,
            breakout_params: BreakoutParams::default(),
            ib_params: IbParams::default(),
            run_state: RunState::Idle,
            last_schema_version: None,
        }
    }

    /// Begin lazy loading strategies if online and not already loading/ready.
    /// Returns `true` when the caller should spawn `sidecar.list_strategies()`.
    pub fn begin_load_strategies(&mut self) -> bool {
        if !self.sidecar_available {
            self.strategies = SidecarLoadState::Offline;
            return false;
        }
        match self.strategies {
            SidecarLoadState::Idle | SidecarLoadState::Error(_) => {
                self.strategies = SidecarLoadState::Loading;
                true
            }
            SidecarLoadState::Offline | SidecarLoadState::Loading | SidecarLoadState::Ready(_) => {
                false
            }
        }
    }

    /// Apply the result of `sidecar.list_strategies()`.
    pub fn apply_strategies_result(&mut self, result: Result<Vec<StrategyDescriptor>, String>) {
        match result {
            Ok(list) => {
                if self.selected_strategies.is_empty() {
                    if let Some(first) = list.first() {
                        self.selected_strategies.insert(first.id.clone());
                    }
                }
                self.strategies = SidecarLoadState::Ready(list);
            }
            Err(err) => {
                self.strategies = SidecarLoadState::Error(err);
            }
        }
    }

    /// Toggle a strategy ID in the active selection.
    pub fn toggle_strategy(&mut self, id: &str) {
        if !self.selected_strategies.remove(id) {
            self.selected_strategies.insert(id.to_string());
        }
    }

    /// Toggle a ticker symbol in the active selection.
    pub fn toggle_ticker(&mut self, ticker: &str) {
        if !self.selected_tickers.remove(ticker) {
            self.selected_tickers.insert(ticker.to_string());
        }
    }

    /// Returns `true` when a report run can be started.
    pub fn can_run_report(&self) -> bool {
        self.sidecar_available
            && !self.selected_strategies.is_empty()
            && !self.selected_tickers.is_empty()
            && !matches!(self.run_state, RunState::Running)
    }

    /// Returns `true` when at least one selected strategy is Volatility Breakout.
    pub fn has_breakout_selected(&self) -> bool {
        self.selected_strategies
            .iter()
            .any(|id| classify_strategy_study(id) == StudyMatch::Breakout)
    }

    /// Returns `true` when at least one selected strategy is Initial Balance.
    pub fn has_ib_selected(&self) -> bool {
        self.selected_strategies
            .iter()
            .any(|id| classify_strategy_study(id) == StudyMatch::InitialBalance)
    }

    /// Set `Filter Stage` (`unfiltered` | `filtered`) for Volatility Breakout.
    pub fn set_filter_stage(&mut self, stage: FilterStage) {
        self.breakout_params.filter_stage = stage;
    }

    /// Set `Base Price` for Volatility Breakout.
    pub fn set_base_price(&mut self, base_price: BasePrice) {
        self.breakout_params.base_price = base_price;
    }

    /// Set `Offset Mode` for Volatility Breakout.
    pub fn set_offset_mode(&mut self, offset_mode: OffsetMode) {
        self.breakout_params.offset_mode = offset_mode;
    }

    /// Set `ATR Window` for Volatility Breakout.
    pub fn set_atr_window(&mut self, window: u32) {
        self.breakout_params.atr_window = window;
    }

    /// Set `Offset (k)` for Volatility Breakout.
    pub fn set_offset_k(&mut self, k: f64) {
        self.breakout_params.k = k;
    }

    /// Set `Direction` for Volatility Breakout.
    pub fn set_direction(&mut self, direction: TradeDirection) {
        self.breakout_params.direction = direction;
    }

    /// Set `Exit Mode` for Volatility Breakout.
    pub fn set_exit_mode(&mut self, exit_mode: ExitMode) {
        self.breakout_params.exit_mode = exit_mode;
    }

    /// Set `Max Bars` for Volatility Breakout (emitted when `exit_mode == MaxBars`).
    pub fn set_max_bars(&mut self, max_bars: u32) {
        self.breakout_params.max_bars = max_bars;
    }

    /// Toggle `Weekend Exit` for Volatility Breakout.
    pub fn toggle_weekend_exit(&mut self) {
        self.breakout_params.weekend_exit = !self.breakout_params.weekend_exit;
    }

    /// Toggle a trading weekday (`0=Mon .. 4=Fri`) for Volatility Breakout.
    pub fn toggle_breakout_dow(&mut self, dow: u8) {
        self.breakout_params.toggle_dow(dow);
    }

    /// Set `IB Mode` for Initial Balance.
    pub fn set_ib_mode(&mut self, mode: IbMode) {
        self.ib_params.ib_mode = mode;
    }

    /// Set `IB Bars` for Initial Balance.
    pub fn set_ib_bars(&mut self, bars: u32) {
        self.ib_params.ib_bars = bars;
    }

    /// Set `Stop (×R)` for Initial Balance.
    pub fn set_stop_r(&mut self, stop_r: f64) {
        self.ib_params.stop_r = stop_r;
    }

    /// Build a deterministic [`EngineRequest`] from the current selection.
    pub fn build_request(&self) -> Option<EngineRequest> {
        if self.selected_strategies.is_empty() || self.selected_tickers.is_empty() {
            return None;
        }
        let mut params = BTreeMap::new();
        for id in &self.selected_strategies {
            match classify_strategy_study(id) {
                StudyMatch::Breakout => {
                    params.insert(id.clone(), self.breakout_params.to_json());
                }
                StudyMatch::InitialBalance => {
                    params.insert(id.clone(), self.ib_params.to_json());
                }
                StudyMatch::None => {}
            }
        }
        Some(EngineRequest {
            tickers: self.selected_tickers.iter().cloned().collect(),
            strategy_ids: self.selected_strategies.iter().cloned().collect(),
            date_range: None,
            session: "utc_daily".to_string(),
            params,
            ambiguity_policy: "ohlc".to_string(),
            costs: CostParams::default(),
            initial_cash: 100_000.0,
        })
    }

    /// Transition to `Running` and return the request payload to send off-thread.
    pub fn begin_run(&mut self) -> Option<EngineRequest> {
        if !self.can_run_report() {
            return None;
        }
        let req = self.build_request()?;
        self.run_state = RunState::Running;
        Some(req)
    }

    /// Apply the result of `sidecar.run_json(&request)`.
    pub fn apply_run_result(&mut self, result: Result<EngineResponse, String>) {
        match result {
            Ok(resp) => {
                self.last_schema_version = Some(resp.schema_version);
                self.run_state = RunState::Done(resp.results);
            }
            Err(err) => {
                self.run_state = RunState::Error(err);
            }
        }
    }
}

/// Normalized robustness verdict bucket for Report Card badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictKind {
    Strong,
    Acceptable,
    Fragile,
    Weak,
    Unknown,
}

impl VerdictKind {
    pub fn from_raw(verdict: &str) -> Self {
        match verdict.trim().to_ascii_lowercase().as_str() {
            "strong" | "pass" | "robust" => Self::Strong,
            "acceptable" | "moderate" | "ok" => Self::Acceptable,
            "fragile" | "caution" | "warn" | "marginal" => Self::Fragile,
            "weak" | "fail" | "reject" | "poor" => Self::Weak,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Strong => "Strong",
            Self::Acceptable => "Acceptable",
            Self::Fragile => "Fragile",
            Self::Weak => "Weak",
            Self::Unknown => "Unknown",
        }
    }

    /// `(foreground, background)` badge colors using the app palette.
    pub fn colors(self) -> (Rgba, Rgba) {
        match self {
            Self::Strong => (UP_FG, UP_BG),
            Self::Acceptable => (ACCENT, NEUTRAL_BG),
            Self::Fragile => (WARN_FG, WARN_BG),
            Self::Weak => (DOWN_FG, DOWN_BG),
            Self::Unknown => (NEUTRAL_FG, NEUTRAL_BG),
        }
    }
}

/// Pre-formatted summary metrics displayed on a compact Report Card.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportMetrics {
    pub pnl: String,
    pub pnl_value: Option<f64>,
    pub win_rate: String,
    pub np_dd: String,
    pub trades: String,
    pub max_dd: String,
}

/// Optional robustness metrics extracted from `StrategyRunResult::robustness`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RobustnessStats {
    pub k_ratio: Option<String>,
    pub sqn: Option<String>,
    pub dsr: Option<String>,
}

impl RobustnessStats {
    pub fn is_empty(&self) -> bool {
        self.k_ratio.is_none() && self.sqn.is_none() && self.dsr.is_none()
    }
}

/// Extract displayable K-Ratio, SQN, and DSR from a `robustness` JSON payload.
pub fn extract_robustness_stats(robustness: &Value) -> RobustnessStats {
    let core = robustness.get("core_metrics").unwrap_or(robustness);
    let fmt = |keys: &[&str]| {
        find_f64(core, keys)
            .or_else(|| find_f64(robustness, keys))
            .filter(|v| v.is_finite())
            .map(|v| format!("{v:.2}"))
    };
    RobustnessStats {
        k_ratio: fmt(&["k_ratio"]),
        sqn: fmt(&["sqn"]),
        dsr: fmt(&["deflated_sharpe_ratio", "dsr"]),
    }
}

/// Normalized equity curve in `[0.0, 1.0]` coordinates (`y = 0.0` min, `y = 1.0` max).
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedEquityCurve {
    pub points: Vec<(f32, f32)>,
    pub baseline_y: f32,
    pub is_positive: bool,
    pub min: f64,
    pub max: f64,
    pub start: f64,
    pub end: f64,
}

/// Extract finite equity values from `StrategyRunResult::equity`.
///
/// Supports `bajang-quant`'s `[{ "net_equity": ... }]` objects, `[ts, val]` pairs,
/// and plain numeric arrays.
pub fn extract_equity_values(equity: &Value) -> Vec<f64> {
    let Some(arr) = equity.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            if let Some(n) = item.as_f64() {
                return n.is_finite().then_some(n);
            }
            if let Some(pair) = item.as_array() {
                return pair
                    .get(1)
                    .or_else(|| pair.first())
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite());
            }
            if let Some(obj) = item.as_object() {
                for key in ["net_equity", "equity", "gross_equity", "value", "y"] {
                    if let Some(v) = obj.get(key).and_then(Value::as_f64) {
                        if v.is_finite() {
                            return Some(v);
                        }
                    }
                }
            }
            None
        })
        .collect()
}

/// Normalize raw equity values into clamped `[0.0, 1.0]` plotting coordinates.
///
/// Returns `None` when there are no finite points. Never produces `NaN` or
/// divides by zero on single-point or flat curves.
pub fn normalize_equity_points(values: &[f64]) -> Option<NormalizedEquityCurve> {
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return None;
    }
    let start = finite[0];
    let end = *finite.last().unwrap_or(&start);
    let min = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let max = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    let is_positive = end >= start;

    if finite.len() == 1 {
        return Some(NormalizedEquityCurve {
            points: vec![(0.5, 0.5)],
            baseline_y: 0.5,
            is_positive: true,
            min,
            max,
            start,
            end,
        });
    }

    if span.is_finite() && span <= f64::EPSILON {
        let denom = (finite.len() - 1) as f32;
        let points = (0..finite.len())
            .map(|i| ((i as f32 / denom).clamp(0.0, 1.0), 0.5))
            .collect();
        return Some(NormalizedEquityCurve {
            points,
            baseline_y: 0.5,
            is_positive,
            min,
            max,
            start,
            end,
        });
    }

    let normalize_y = |v: f64| -> f32 {
        let y = if span.is_finite() {
            (v - min) / span
        } else {
            let half_span = (max * 0.5) - (min * 0.5);
            if half_span.is_finite() && half_span > 0.0 {
                ((v * 0.5) - (min * 0.5)) / half_span
            } else {
                0.5
            }
        };
        let y_f32 = y as f32;
        if y_f32.is_finite() {
            y_f32.clamp(0.0, 1.0)
        } else {
            0.5
        }
    };

    let denom = (finite.len() - 1) as f32;
    let points = finite
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = (i as f32 / denom).clamp(0.0, 1.0);
            (x, normalize_y(*v))
        })
        .collect();
    let baseline_y = normalize_y(start);

    Some(NormalizedEquityCurve {
        points,
        baseline_y,
        is_positive,
        min,
        max,
        start,
        end,
    })
}

/// Compact inline equity curve sparkline for Home Report Cards.
pub fn equity_sparkline(equity: &Value, pnl_override: Option<f64>) -> Div {
    let values = extract_equity_values(equity);
    let normalized = normalize_equity_points(&values);

    let Some(curve) = normalized else {
        return div()
            .w_full()
            .h(px(64.))
            .rounded_md()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(MUTED)
            .child("No equity curve");
    };

    let is_positive = pnl_override
        .filter(|v| v.is_finite())
        .map(|v| v >= 0.0)
        .unwrap_or(curve.is_positive);
    let line_color = if is_positive { UP_FG } else { DOWN_FG };

    div()
        .w_full()
        .h(px(64.))
        .rounded_md()
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let pad_x = 6.0_f32;
                    let pad_y = 6.0_f32;
                    let left = f32::from(bounds.origin.x) + pad_x;
                    let top = f32::from(bounds.origin.y) + pad_y;
                    let w = (f32::from(bounds.size.width) - pad_x * 2.0).max(1.0);
                    let h = (f32::from(bounds.size.height) - pad_y * 2.0).max(1.0);

                    // Subtle dashed start-equity reference line.
                    let base_y = top + (1.0 - curve.baseline_y.clamp(0.0, 1.0)) * h;
                    let dash_color = Rgba {
                        r: MUTED.r,
                        g: MUTED.g,
                        b: MUTED.b,
                        a: 0.45,
                    };
                    let mut x = left;
                    let right = left + w;
                    let dash = 4.0_f32;
                    let gap = 3.0_f32;
                    while x < right {
                        let seg_w = (right - x).min(dash);
                        window.paint_quad(fill(
                            Bounds::new(point(px(x), px(base_y)), size(px(seg_w), px(1.0))),
                            dash_color,
                        ));
                        x += dash + gap;
                    }

                    if curve.points.len() == 1 {
                        let (nx, ny) = curve.points[0];
                        let cx = left + nx.clamp(0.0, 1.0) * w;
                        let cy = top + (1.0 - ny.clamp(0.0, 1.0)) * h;
                        window.paint_quad(fill(
                            Bounds::new(point(px(cx - 2.5), px(cy - 2.5)), size(px(5.0), px(5.0))),
                            line_color,
                        ));
                        return;
                    }

                    let mut builder = PathBuilder::stroke(px(1.5));
                    let mut iter = curve.points.iter().copied();
                    if let Some((nx0, ny0)) = iter.next() {
                        let x0 = left + nx0.clamp(0.0, 1.0) * w;
                        let y0 = top + (1.0 - ny0.clamp(0.0, 1.0)) * h;
                        builder.move_to(point(px(x0), px(y0)));
                        for (nx, ny) in iter {
                            let px_x = left + nx.clamp(0.0, 1.0) * w;
                            let px_y = top + (1.0 - ny.clamp(0.0, 1.0)) * h;
                            builder.line_to(point(px(px_x), px(px_y)));
                        }
                        if let Ok(path) = builder.build() {
                            window.paint_path(path, line_color);
                        }
                    }
                },
            )
            .size_full(),
        )
}

fn find_f64(value: &Value, keys: &[&str]) -> Option<f64> {
    let obj = value.as_object()?;
    for key in keys {
        if let Some(n) = obj.get(*key).and_then(Value::as_f64) {
            return Some(n);
        }
    }
    None
}

fn find_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    let obj = value.as_object()?;
    for key in keys {
        if let Some(v) = obj.get(*key) {
            if let Some(u) = v.as_u64() {
                return Some(u);
            }
            if let Some(f) = v.as_f64() {
                if f.is_finite() && f >= 0.0 {
                    return Some(f.round() as u64);
                }
            }
        }
    }
    None
}

fn format_signed_money(v: f64) -> String {
    if v >= 0.0 {
        format!("+${v:.2}")
    } else {
        format!("-${:.2}", v.abs())
    }
}

fn format_win_rate(v: f64) -> String {
    let pct = if (0.0..=1.0).contains(&v) { v * 100.0 } else { v };
    format!("{pct:.1}%")
}

/// Extract display metrics from a [`StrategyRunResult::summary`] JSON object.
pub fn extract_report_metrics(summary: &Value) -> ReportMetrics {
    let pnl_value = find_f64(summary, &["total_net_pnl", "net_pnl", "pnl", "total_pnl"])
        .filter(|v| v.is_finite());
    let pnl = pnl_value
        .map(format_signed_money)
        .unwrap_or_else(|| "—".to_string());
    let win_rate = find_f64(summary, &["win_rate", "win_rate_pct", "winrate"])
        .filter(|v| v.is_finite())
        .map(format_win_rate)
        .unwrap_or_else(|| "—".to_string());
    let np_dd = find_f64(
        summary,
        &[
            "np_dd_ratio_net",
            "np_dd",
            "net_profit_to_max_dd",
            "recovery_factor",
            "return_over_dd",
        ],
    )
    .filter(|v| v.is_finite())
    .map(|v| format!("{v:.2}"))
    .unwrap_or_else(|| "—".to_string());
    let trades = find_u64(
        summary,
        &["trade_count", "trades", "num_trades", "total_trades"],
    )
    .map(|n| n.to_string())
    .unwrap_or_else(|| "—".to_string());
    let max_dd = find_f64(
        summary,
        &[
            "max_drawdown_net",
            "max_dd",
            "max_drawdown",
            "max_drawdown_pct",
        ],
    )
    .filter(|v| v.is_finite())
    .map(|v| format!("{v:.2}"))
    .unwrap_or_else(|| "—".to_string());

    ReportMetrics {
        pnl,
        pnl_value,
        win_rate,
        np_dd,
        trades,
        max_dd,
    }
}

/// Which existing Chart study toggle matches a strategy ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyMatch {
    InitialBalance,
    Breakout,
    None,
}

/// Classify a sidecar `strategy_id` into the existing Chart study mode.
pub fn classify_strategy_study(strategy_id: &str) -> StudyMatch {
    let id = strategy_id.trim().to_ascii_lowercase();
    if id == "ib"
        || id.starts_with("ib_")
        || id.starts_with("ib-")
        || id.contains("_ib")
        || id.contains("initial_balance")
    {
        return StudyMatch::InitialBalance;
    }
    if id == "vb"
        || id.starts_with("vb_")
        || id.starts_with("vb-")
        || id.contains("volatility")
        || id.contains("breakout")
    {
        return StudyMatch::Breakout;
    }
    StudyMatch::None
}

/// Output of the pure `View on Chart` handoff helper.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartHandoff {
    pub view: AppView,
    pub asset_idx: Option<usize>,
    pub volatility_breakout: bool,
    pub enable_ib_overlays: bool,
    pub study_match: StudyMatch,
    pub chart_payload: Option<ChartPayload>,
}

fn payload_is_empty(payload: &ChartPayload) -> bool {
    payload.segments.is_empty()
        && payload.bands.is_empty()
        && payload.markers.is_empty()
        && payload.series.is_empty()
}

/// Pure, unit-testable helper computing the state transition when the user
/// clicks **View on Chart** on a report card.
pub fn build_chart_handoff(
    result: &StrategyRunResult,
    available_symbols: &[&str],
) -> ChartHandoff {
    let asset_idx = available_symbols
        .iter()
        .position(|sym| sym.eq_ignore_ascii_case(&result.ticker));
    let study_match = classify_strategy_study(&result.strategy_id);
    let chart_payload = (!payload_is_empty(&result.chart_payload))
        .then(|| result.chart_payload.clone());

    ChartHandoff {
        view: AppView::Chart,
        asset_idx,
        volatility_breakout: matches!(study_match, StudyMatch::Breakout),
        enable_ib_overlays: matches!(study_match, StudyMatch::InitialBalance),
        study_match,
        chart_payload,
    }
}

/// Small labeled pill displaying a strategy verdict badge.
pub fn verdict_badge(verdict: &str) -> Div {
    let kind = VerdictKind::from_raw(verdict);
    let (fg, bg) = kind.colors();
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
        .child(kind.label())
}

/// Compact offline banner rendered when `QuantSidecar::is_available()` is false.
pub fn offline_card() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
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
                .gap_2()
                .child(
                    div()
                        .w(px(8.))
                        .h(px(8.))
                        .rounded_full()
                        .bg(WARN_FG),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(OFFLINE_TITLE),
                ),
        )
        .child(div().text_xs().text_color(MUTED).child(offline_hint()))
}

/// Convert a raw sidecar strategy category ID into a clean human-readable label.
///
/// Drops duplicate raw IDs from strategy card footers so cards show labels like
/// `Breakout` or `Opening Range` instead of `breakout · breakout`.
pub fn format_strategy_category_label(category: &str) -> String {
    let trimmed = category.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "breakout" => "Breakout".to_string(),
        "opening_range" => "Opening Range".to_string(),
        "volatility_breakout" => "Volatility Breakout".to_string(),
        "mean_reversion" => "Mean Reversion".to_string(),
        "" => "Strategy".to_string(),
        _ => trimmed
            .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// First-run onboarding steps displayed below the ticker/Run Report row
/// before any report has been executed.
pub const EMPTY_STATE_STEPS: &[(&str, &str)] = &[
    ("1. Pick a strategy", "Volatility Breakout or Initial Balance"),
    (
        "2. Tune & select markets",
        "Start Unfiltered Strategy before adding filters",
    ),
    (
        "3. Run Report & inspect",
        "Compare equity curves & robustness checks, then click View on Chart",
    ),
];

/// Clean 3-step empty state rendered below the ticker/Run Report row when `RunState::Idle`.
pub fn empty_report_state() -> Div {
    EMPTY_STATE_STEPS.iter().fold(
        div().flex().flex_row().flex_wrap().gap_2(),
        |row, (title, detail)| {
            row.child(
                div()
                    .flex_1()
                    .min_w(px(220.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_lg()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(TEXT)
                            .child(*title),
                    )
                    .child(div().text_xs().text_color(MUTED).child(*detail)),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bajang_core::quant_contract::{ChartBand, ChartSegment};
    use serde_json::json;

    fn sample_descriptor(id: &str, name: &str, desc: &str) -> StrategyDescriptor {
        StrategyDescriptor {
            id: id.to_string(),
            name: name.to_string(),
            description: desc.to_string(),
            category: "intraday".to_string(),
            params_schema: json!({}),
            overlay_kinds: vec!["segments".to_string(), "bands".to_string()],
        }
    }

    fn sample_result(
        ticker: &str,
        strategy_id: &str,
        verdict: &str,
        with_payload: bool,
    ) -> StrategyRunResult {
        let chart_payload = if with_payload {
            let segment: ChartSegment = serde_json::from_value(json!({
                "t0": "2025-02-03T14:30:00Z",
                "t1": "2025-02-03T16:00:00Z",
                "price": 2800.0,
                "label": "IBH",
                "role": "ibh"
            }))
            .expect("segment");
            let band: ChartBand = serde_json::from_value(json!({
                "t0": "2025-02-03T14:30:00Z",
                "t1": "2025-02-03T16:00:00Z",
                "y_low": 2790.0,
                "y_high": 2800.0,
                "label": "Bullish IB",
                "role": "bullish_ib"
            }))
            .expect("band");
            ChartPayload {
                segments: vec![segment],
                bands: vec![band],
                markers: Vec::new(),
                series: Vec::new(),
            }
        } else {
            ChartPayload::default()
        };

        StrategyRunResult {
            ticker: ticker.to_string(),
            strategy_id: strategy_id.to_string(),
            summary: json!({
                "net_pnl": 1420.75,
                "win_rate": 0.625,
                "np_dd": 2.41,
                "trades": 32,
                "max_dd": 589.5
            }),
            robustness: json!({ "score": 0.84 }),
            verdict: verdict.to_string(),
            trades: json!([]),
            equity: json!([]),
            chart_payload,
        }
    }

    #[test]
    fn offline_state_when_sidecar_unavailable() {
        let mut state = StrategiesHomeState::new(false, Some("XAUUSD"));
        assert_eq!(state.strategies, SidecarLoadState::Offline);
        assert!(!state.begin_load_strategies());
        assert!(!state.can_run_report());
        assert!(state.begin_run().is_none());
        assert_eq!(OFFLINE_TITLE, "Quant engine not connected");
        assert!(offline_hint().contains(BIN_ENV_VAR));
    }

    #[test]
    fn strategy_and_ticker_selection_state_machine() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        assert_eq!(state.strategies, SidecarLoadState::Idle);
        assert!(state.begin_load_strategies());
        assert_eq!(state.strategies, SidecarLoadState::Loading);
        assert!(!state.begin_load_strategies());

        let list = vec![
            sample_descriptor("ib_retest", "IB Retest", "Trades Bullish IB / Bearish IB"),
            sample_descriptor("volatility_breakout", "Volatility Breakout", "Breakout model"),
        ];
        state.apply_strategies_result(Ok(list));
        assert!(matches!(state.strategies, SidecarLoadState::Ready(_)));
        // First strategy auto-selected, default ticker selected.
        assert!(state.selected_strategies.contains("ib_retest"));
        assert!(state.selected_tickers.contains("XAUUSD"));
        assert!(state.can_run_report());

        // Toggle second strategy and another ticker.
        state.toggle_strategy("volatility_breakout");
        state.toggle_ticker("EURUSD");
        let req = state.begin_run().expect("request must be built");
        assert_eq!(state.run_state, RunState::Running);
        assert!(!state.can_run_report());
        assert_eq!(req.strategy_ids, vec!["ib_retest", "volatility_breakout"]);
        assert_eq!(req.tickers, vec!["EURUSD", "XAUUSD"]);

        // Apply response.
        state.apply_run_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![sample_result("XAUUSD", "ib_retest", "Strong", true)],
        }));
        assert_eq!(state.last_schema_version.as_deref(), Some("0.2.0"));
        assert!(matches!(state.run_state, RunState::Done(ref r) if r.len() == 1));
        assert!(state.can_run_report());
    }

    #[test]
    fn view_on_chart_handoff_for_ib_and_breakout() {
        let symbols = ["XAUUSD", "EURUSD", "US500"];

        let ib_res = sample_result("eurusd", "ib_breakout", "Strong", true);
        let ib_handoff = build_chart_handoff(&ib_res, &symbols);
        assert_eq!(ib_handoff.view, AppView::Chart);
        assert_eq!(ib_handoff.asset_idx, Some(1));
        assert_eq!(ib_handoff.study_match, StudyMatch::InitialBalance);
        assert!(!ib_handoff.volatility_breakout);
        assert!(ib_handoff.enable_ib_overlays);
        assert!(ib_handoff.chart_payload.is_some());

        let vb_res = sample_result("US500", "volatility_breakout", "Acceptable", false);
        let vb_handoff = build_chart_handoff(&vb_res, &symbols);
        assert_eq!(vb_handoff.view, AppView::Chart);
        assert_eq!(vb_handoff.asset_idx, Some(2));
        assert_eq!(vb_handoff.study_match, StudyMatch::Breakout);
        assert!(vb_handoff.volatility_breakout);
        assert!(!vb_handoff.enable_ib_overlays);
        assert!(vb_handoff.chart_payload.is_none());

        let unknown_res = sample_result("NVDA", "custom_mean_rev", "Fragile", false);
        let unknown_handoff = build_chart_handoff(&unknown_res, &symbols);
        assert_eq!(unknown_handoff.asset_idx, None);
        assert_eq!(unknown_handoff.study_match, StudyMatch::None);
    }

    #[test]
    fn report_metrics_and_verdict_badges_format_correctly() {
        let metrics = extract_report_metrics(&json!({
            "net_pnl": -245.5,
            "win_rate": 48.2,
            "np_dd": 1.35,
            "trades": 19,
            "max_dd": 181.85
        }));
        assert_eq!(metrics.pnl, "-$245.50");
        assert_eq!(metrics.win_rate, "48.2%");
        assert_eq!(metrics.np_dd, "1.35");
        assert_eq!(metrics.trades, "19");
        assert_eq!(metrics.max_dd, "181.85");

        let ratio_wr = extract_report_metrics(&json!({ "win_rate": 0.625, "net_pnl": 500 }));
        assert_eq!(ratio_wr.win_rate, "62.5%");
        assert_eq!(ratio_wr.pnl, "+$500.00");
        assert_eq!(ratio_wr.trades, "—");

        assert_eq!(VerdictKind::from_raw("Strong"), VerdictKind::Strong);
        assert_eq!(VerdictKind::from_raw("pass"), VerdictKind::Strong);
        assert_eq!(VerdictKind::from_raw("Acceptable"), VerdictKind::Acceptable);
        assert_eq!(VerdictKind::from_raw("Fragile"), VerdictKind::Fragile);
        assert_eq!(VerdictKind::from_raw("Weak"), VerdictKind::Weak);
        assert_eq!(VerdictKind::from_raw("fail"), VerdictKind::Weak);
        assert_eq!(VerdictKind::from_raw("mystery"), VerdictKind::Unknown);
    }

    #[test]
    fn terminology_uses_bullish_and_bearish_ib() {
        let normalized = normalize_ib_terminology("Green IB breakout / Red IB fade");
        assert_eq!(normalized, "Bullish IB breakout / Bearish IB fade");
        assert!(!normalized.contains("Green IB"));
        assert!(!normalized.contains("Red IB"));
    }

    #[test]
    fn default_strategy_params_match_contract() {
        let state = StrategiesHomeState::new(true, Some("XAUUSD"));
        assert_eq!(state.breakout_params.filter_stage, FilterStage::Unfiltered);
        assert_eq!(state.breakout_params.base_price, BasePrice::SessionOpen);
        assert_eq!(state.breakout_params.offset_mode, OffsetMode::Atr);
        assert_eq!(state.breakout_params.atr_window, 5);
        assert_eq!(state.breakout_params.k, 0.25);
        assert_eq!(state.breakout_params.direction, TradeDirection::Both);
        assert_eq!(state.breakout_params.exit_mode, ExitMode::Eod);
        assert!(!state.breakout_params.weekend_exit);
        assert_eq!(
            state.breakout_params.to_json(),
            json!({
                "filter_stage": "unfiltered",
                "base_price": "session_open",
                "offset_mode": "atr",
                "atr_window": 5,
                "k": 0.25,
                "direction": "both",
                "exit_mode": "eod",
                "weekend_exit": false
            })
        );

        assert_eq!(state.ib_params.ib_mode, IbMode::Both);
        assert_eq!(state.ib_params.ib_bars, 12);
        assert_eq!(state.ib_params.stop_r, 0.25);
        assert_eq!(
            state.ib_params.to_json(),
            json!({ "ib_mode": "both", "ib_bars": 12, "stop_r": 0.25 })
        );
    }

    #[test]
    fn toggling_param_pills_emits_expected_engine_request_json() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.toggle_strategy("breakout");
        state.toggle_strategy("ib");

        // Defaults emitted for both selected strategies.
        let req = state.build_request().expect("request");
        assert_eq!(
            req.params.get("breakout"),
            Some(&json!({
                "filter_stage": "unfiltered",
                "base_price": "session_open",
                "offset_mode": "atr",
                "atr_window": 5,
                "k": 0.25,
                "direction": "both",
                "exit_mode": "eod",
                "weekend_exit": false
            }))
        );
        assert_eq!(
            req.params.get("ib"),
            Some(&json!({ "ib_mode": "both", "ib_bars": 12, "stop_r": 0.25 }))
        );

        // Update all Breakout and IB pills.
        state.set_filter_stage(FilterStage::Filtered);
        state.set_base_price(BasePrice::PrevClose);
        state.set_offset_mode(OffsetMode::Crabel);
        state.set_atr_window(20);
        state.set_offset_k(0.75);
        state.set_direction(TradeDirection::Long);
        state.set_exit_mode(ExitMode::MaxBars);
        state.set_max_bars(8);
        state.toggle_weekend_exit();
        state.set_ib_mode(IbMode::Reversal);
        state.set_ib_bars(18);
        state.set_stop_r(0.5);

        let updated = state.build_request().expect("updated request");
        assert_eq!(
            updated.params.get("breakout"),
            Some(&json!({
                "filter_stage": "filtered",
                "base_price": "prev_close",
                "offset_mode": "crabel",
                "atr_window": 20,
                "k": 0.75,
                "direction": "long",
                "exit_mode": "max_bars",
                "max_bars": 8,
                "weekend_exit": true
            }))
        );
        assert_eq!(
            updated.params.get("ib"),
            Some(&json!({ "ib_mode": "reversal", "ib_bars": 18, "stop_r": 0.5 }))
        );
    }

    #[test]
    fn switching_strategies_preserves_param_selections() {
        let mut state = StrategiesHomeState::new(true, Some("EURUSD"));
        state.toggle_strategy("breakout");
        state.set_filter_stage(FilterStage::Filtered);
        state.set_base_price(BasePrice::PrevHigh);
        state.set_offset_mode(OffsetMode::Sheldon);
        state.set_atr_window(40);
        state.set_offset_k(1.0);
        state.set_direction(TradeDirection::Short);
        state.set_exit_mode(ExitMode::MaxBars);
        state.set_max_bars(10);
        state.toggle_weekend_exit();
        assert!(state.has_breakout_selected());
        assert!(!state.has_ib_selected());

        // Switch from breakout to ib.
        state.toggle_strategy("breakout");
        state.toggle_strategy("ib");
        assert!(!state.has_breakout_selected());
        assert!(state.has_ib_selected());

        state.set_ib_mode(IbMode::Breakout);
        state.set_ib_bars(6);
        state.set_stop_r(0.0);

        // Only IB params appear in request while Breakout is deselected.
        let ib_req = state.build_request().expect("ib request");
        assert!(!ib_req.params.contains_key("breakout"));
        assert_eq!(
            ib_req.params.get("ib"),
            Some(&json!({ "ib_mode": "breakout", "ib_bars": 6, "stop_r": 0.0 }))
        );

        // Re-enable breakout and verify previous selections were preserved.
        state.toggle_strategy("breakout");
        let both_req = state.build_request().expect("both request");
        assert_eq!(
            both_req.params.get("breakout"),
            Some(&json!({
                "filter_stage": "filtered",
                "base_price": "prev_high",
                "offset_mode": "sheldon",
                "atr_window": 40,
                "k": 1.0,
                "direction": "short",
                "exit_mode": "max_bars",
                "max_bars": 10,
                "weekend_exit": true
            }))
        );
        assert_eq!(
            both_req.params.get("ib"),
            Some(&json!({ "ib_mode": "breakout", "ib_bars": 6, "stop_r": 0.0 }))
        );

        // Deselect all -> build_request returns None without panicking.
        state.toggle_strategy("breakout");
        state.toggle_strategy("ib");
        assert!(!state.has_breakout_selected());
        assert!(!state.has_ib_selected());
        assert!(state.build_request().is_none());
    }

    #[test]
    fn pill_label_formatting_is_compact() {
        assert_eq!(format_k_pill(0.25), "0.25");
        assert_eq!(format_k_pill(0.5), "0.5");
        assert_eq!(format_k_pill(0.75), "0.75");
        assert_eq!(format_k_pill(1.0), "1.0");
        assert_eq!(format_stop_r_pill(0.0), "0");
        assert_eq!(format_stop_r_pill(0.25), "0.25");
        assert_eq!(format_stop_r_pill(0.5), "0.5");
    }

    #[test]
    fn default_all_weekdays_enabled_omits_exclude_dows() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.toggle_strategy("breakout");
        assert_eq!(state.breakout_params.enabled_dows, [true; 5]);
        assert!(state.breakout_params.exclude_dows().is_empty());

        let req = state.build_request().expect("request");
        let params = req.params.get("breakout").expect("breakout params");
        assert!(params.get("exclude_dows").is_none());
    }

    #[test]
    fn toggling_thu_off_emits_bajang_quant_exclude_dows_index() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.toggle_strategy("breakout");
        // bajang-quant numbering: 0=Mon, 1=Tue, 2=Wed, 3=Thu, 4=Fri
        state.set_filter_stage(FilterStage::Filtered);
        state.toggle_breakout_dow(3);
        assert!(!state.breakout_params.is_dow_enabled(3));
        assert!(state.breakout_params.is_dow_enabled(0));
        assert_eq!(state.breakout_params.exclude_dows(), vec![3]);

        let req = state.build_request().expect("request");
        assert_eq!(
            req.params.get("breakout"),
            Some(&json!({
                "filter_stage": "filtered",
                "base_price": "session_open",
                "offset_mode": "atr",
                "atr_window": 5,
                "k": 0.25,
                "direction": "both",
                "exit_mode": "eod",
                "weekend_exit": false,
                "exclude_dows": [3]
            }))
        );

        // Switching back to unfiltered omits exclude_dows while preserving toggle state.
        state.set_filter_stage(FilterStage::Unfiltered);
        let unfiltered_req = state.build_request().expect("unfiltered req");
        let unfiltered_params = unfiltered_req
            .params
            .get("breakout")
            .expect("breakout params");
        assert_eq!(
            unfiltered_params.get("filter_stage"),
            Some(&json!("unfiltered"))
        );
        assert!(unfiltered_params.get("exclude_dows").is_none());
        assert!(!state.breakout_params.is_dow_enabled(3));

        // Returning to filtered restores exclude_dows.
        state.set_filter_stage(FilterStage::Filtered);
        let refiltered = state.build_request().expect("refiltered req");
        assert_eq!(
            refiltered
                .params
                .get("breakout")
                .and_then(|v| v.get("exclude_dows")),
            Some(&json!([3]))
        );

        // Preserved across strategy toggles.
        state.toggle_strategy("breakout");
        state.toggle_strategy("ib");
        assert!(!state.build_request().expect("ib req").params.contains_key("breakout"));
        state.toggle_strategy("breakout");
        let restored = state.build_request().expect("restored req");
        assert_eq!(
            restored
                .params
                .get("breakout")
                .and_then(|v| v.get("exclude_dows")),
            Some(&json!([3]))
        );

        // Re-enabling Thu removes exclude_dows again.
        state.toggle_breakout_dow(3);
        let clean = state.build_request().expect("clean req");
        assert!(clean
            .params
            .get("breakout")
            .and_then(|v| v.get("exclude_dows"))
            .is_none());
    }

    #[test]
    fn every_unfiltered_workflow_pill_maps_to_exact_quant_json() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.toggle_strategy("breakout");

        for (stage, expected) in [
            (FilterStage::Unfiltered, "unfiltered"),
            (FilterStage::Filtered, "filtered"),
        ] {
            state.set_filter_stage(stage);
            let p = state.build_request().unwrap().params["breakout"].clone();
            assert_eq!(p["filter_stage"], json!(expected));
        }

        for (base, expected) in [
            (BasePrice::SessionOpen, "session_open"),
            (BasePrice::PrevClose, "prev_close"),
            (BasePrice::PrevHigh, "prev_high"),
            (BasePrice::PrevLow, "prev_low"),
        ] {
            state.set_base_price(base);
            let p = state.build_request().unwrap().params["breakout"].clone();
            assert_eq!(p["base_price"], json!(expected));
        }

        for (mode, expected) in [
            (OffsetMode::Atr, "atr"),
            (OffsetMode::PrevRange, "prev_range"),
            (OffsetMode::Sheldon, "sheldon"),
            (OffsetMode::Crabel, "crabel"),
        ] {
            state.set_offset_mode(mode);
            let p = state.build_request().unwrap().params["breakout"].clone();
            assert_eq!(p["offset_mode"], json!(expected));
        }

        for (dir, expected) in [
            (TradeDirection::Both, "both"),
            (TradeDirection::Long, "long"),
            (TradeDirection::Short, "short"),
        ] {
            state.set_direction(dir);
            let p = state.build_request().unwrap().params["breakout"].clone();
            assert_eq!(p["direction"], json!(expected));
        }

        state.set_exit_mode(ExitMode::Eod);
        let eod = state.build_request().unwrap().params["breakout"].clone();
        assert_eq!(eod["exit_mode"], json!("eod"));
        assert!(eod.get("max_bars").is_none());

        state.set_exit_mode(ExitMode::MaxBars);
        for &bars in MAX_BARS_OPTIONS {
            state.set_max_bars(bars);
            let mb = state.build_request().unwrap().params["breakout"].clone();
            assert_eq!(mb["exit_mode"], json!("max_bars"));
            assert_eq!(mb["max_bars"], json!(bars));
        }

        state.toggle_weekend_exit();
        assert_eq!(
            state.build_request().unwrap().params["breakout"]["weekend_exit"],
            json!(true)
        );
        state.toggle_weekend_exit();
        assert_eq!(
            state.build_request().unwrap().params["breakout"]["weekend_exit"],
            json!(false)
        );
    }

    #[test]
    fn equity_curve_normalization_handles_edge_cases_safely() {
        // Empty
        assert!(normalize_equity_points(&[]).is_none());

        // Single point -> finite, clamped, no div-by-zero
        let single = normalize_equity_points(&[100_000.0]).expect("single curve");
        assert_eq!(single.points.len(), 1);
        assert_eq!(single.points[0], (0.5, 0.5));
        assert_eq!(single.baseline_y, 0.5);
        assert!(single.is_positive);

        // Flat curve -> all y == 0.5, x spans [0.0, 1.0]
        let flat = normalize_equity_points(&[100_000.0, 100_000.0, 100_000.0]).expect("flat");
        assert_eq!(flat.points.len(), 3);
        assert!((flat.points[0].0 - 0.0).abs() < 1e-6);
        assert!((flat.points[1].0 - 0.5).abs() < 1e-6);
        assert!((flat.points[2].0 - 1.0).abs() < 1e-6);
        assert!(flat.points.iter().all(|(_, y)| (*y - 0.5).abs() < 1e-6));
        assert!(flat.baseline_y.is_finite());

        // Rising curve
        let rising = normalize_equity_points(&[100.0, 120.0, 150.0]).expect("rising");
        assert!(rising.is_positive);
        assert!((rising.points[0].1 - 0.0).abs() < 1e-6);
        assert!((rising.points[1].1 - 0.4).abs() < 1e-6);
        assert!((rising.points[2].1 - 1.0).abs() < 1e-6);
        assert!((rising.baseline_y - 0.0).abs() < 1e-6);

        // Falling curve + non-finite filtering
        let falling = normalize_equity_points(&[200.0, f64::NAN, 150.0, f64::INFINITY, 100.0])
            .expect("falling");
        assert!(!falling.is_positive);
        assert_eq!(falling.points.len(), 3);
        assert!((falling.points[0].1 - 1.0).abs() < 1e-6);
        assert!((falling.points[1].1 - 0.5).abs() < 1e-6);
        assert!((falling.points[2].1 - 0.0).abs() < 1e-6);
        assert!((falling.baseline_y - 1.0).abs() < 1e-6);
        assert!(falling
            .points
            .iter()
            .all(|(x, y)| x.is_finite() && y.is_finite() && (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y)));
    }

    #[test]
    fn equity_curve_normalization_handles_extreme_finite_values() {
        let extreme = normalize_equity_points(&[f64::MIN, f64::MAX]).expect("extreme curve");
        assert!(extreme.is_positive);
        assert_eq!(extreme.points.len(), 2);
        assert!(extreme.baseline_y.is_finite());
        assert!((0.0..=1.0).contains(&extreme.baseline_y));
        assert!((extreme.points[0].1 - 0.0).abs() < 1e-6);
        assert!((extreme.points[1].1 - 1.0).abs() < 1e-6);
        assert!(extreme.points.iter().all(|(x, y)| {
            x.is_finite() && y.is_finite() && (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y)
        }));
    }

    #[test]
    fn extract_equity_values_supports_quant_objects_and_pairs() {
        let obj_eq = json!([
            { "idx": 0, "net_equity": 100000.0 },
            { "idx": 1, "net_equity": 100450.5 },
            { "idx": 2, "net_equity": 100200.0 }
        ]);
        assert_eq!(
            extract_equity_values(&obj_eq),
            vec![100_000.0, 100_450.5, 100_200.0]
        );

        let pair_eq = json!([[1741617000, 100000.0], [1741622400, 101250.5]]);
        assert_eq!(extract_equity_values(&pair_eq), vec![100_000.0, 101_250.5]);

        let num_eq = json!([10.0, 12.5, 11.0]);
        assert_eq!(extract_equity_values(&num_eq), vec![10.0, 12.5, 11.0]);
    }

    #[test]
    fn extract_robustness_and_backtest_summary_fields() {
        let metrics = extract_report_metrics(&json!({
            "total_net_pnl": 1825.25,
            "win_rate": 0.58,
            "np_dd_ratio_net": 3.12,
            "trade_count": 24,
            "max_drawdown_net": 585.0
        }));
        assert_eq!(metrics.pnl, "+$1825.25");
        assert_eq!(metrics.pnl_value, Some(1825.25));
        assert_eq!(metrics.win_rate, "58.0%");
        assert_eq!(metrics.np_dd, "3.12");
        assert_eq!(metrics.trades, "24");
        assert_eq!(metrics.max_dd, "585.00");

        let rob = extract_robustness_stats(&json!({
            "core_metrics": {
                "k_ratio": 1.42,
                "sqn": 2.15,
                "deflated_sharpe_ratio": 0.89
            }
        }));
        assert!(!rob.is_empty());
        assert_eq!(rob.k_ratio.as_deref(), Some("1.42"));
        assert_eq!(rob.sqn.as_deref(), Some("2.15"));
        assert_eq!(rob.dsr.as_deref(), Some("0.89"));

        assert!(extract_robustness_stats(&json!({})).is_empty());
    }

    #[test]
    fn strategy_category_labels_are_human_readable() {
        assert_eq!(format_strategy_category_label("breakout"), "Breakout");
        assert_eq!(
            format_strategy_category_label("opening_range"),
            "Opening Range"
        );
        assert_eq!(
            format_strategy_category_label("volatility_breakout"),
            "Volatility Breakout"
        );
        assert_eq!(
            format_strategy_category_label("mean_reversion"),
            "Mean Reversion"
        );
        assert_eq!(format_strategy_category_label("trend_follow"), "Trend Follow");
        assert_eq!(format_strategy_category_label(""), "Strategy");
    }

    #[test]
    fn empty_state_steps_cover_first_run_workflow() {
        assert_eq!(EMPTY_STATE_STEPS.len(), 3);
        assert_eq!(EMPTY_STATE_STEPS[0].0, "1. Pick a strategy");
        assert!(EMPTY_STATE_STEPS[0].1.contains("Volatility Breakout"));
        assert!(EMPTY_STATE_STEPS[0].1.contains("Initial Balance"));
        assert_eq!(EMPTY_STATE_STEPS[1].0, "2. Tune & select markets");
        assert!(EMPTY_STATE_STEPS[1].1.contains("Unfiltered Strategy"));
        assert_eq!(EMPTY_STATE_STEPS[2].0, "3. Run Report & inspect");
        assert!(EMPTY_STATE_STEPS[2].1.contains("View on Chart"));
    }
}
