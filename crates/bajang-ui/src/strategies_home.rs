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
use gpui::{div, prelude::*, px, Div, FontWeight, Rgba};
use serde_json::Value;

use crate::nav_rail::AppView;
use crate::theme::{
    ACCENT, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG, NEUTRAL_FG, TEXT, UP_BG, UP_FG,
    WARN_BG, WARN_FG,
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
/// Available IB duration presets (in bars) for Initial Balance.
pub const IB_BARS_OPTIONS: &[u32] = &[6, 12, 18];
/// Available stop presets (multiples of IB range R) for Initial Balance.
pub const STOP_R_OPTIONS: &[f64] = &[0.0, 0.25, 0.5];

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
    pub atr_window: u32,
    pub k: f64,
}

impl Default for BreakoutParams {
    fn default() -> Self {
        Self {
            atr_window: 5,
            k: 0.25,
        }
    }
}

impl BreakoutParams {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "atr_window": self.atr_window,
            "k": self.k,
        })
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

    /// Set `ATR Window` for Volatility Breakout.
    pub fn set_atr_window(&mut self, window: u32) {
        self.breakout_params.atr_window = window;
    }

    /// Set `Offset (k)` for Volatility Breakout.
    pub fn set_offset_k(&mut self, k: f64) {
        self.breakout_params.k = k;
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportMetrics {
    pub pnl: String,
    pub win_rate: String,
    pub np_dd: String,
    pub trades: String,
    pub max_dd: String,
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
    let pnl = find_f64(summary, &["net_pnl", "pnl", "total_pnl"])
        .map(format_signed_money)
        .unwrap_or_else(|| "—".to_string());
    let win_rate = find_f64(summary, &["win_rate", "win_rate_pct", "winrate"])
        .map(format_win_rate)
        .unwrap_or_else(|| "—".to_string());
    let np_dd = find_f64(
        summary,
        &[
            "np_dd",
            "net_profit_to_max_dd",
            "recovery_factor",
            "return_over_dd",
        ],
    )
    .map(|v| format!("{v:.2}"))
    .unwrap_or_else(|| "—".to_string());
    let trades = find_u64(
        summary,
        &["trades", "trade_count", "num_trades", "total_trades"],
    )
    .map(|n| n.to_string())
    .unwrap_or_else(|| "—".to_string());
    let max_dd = find_f64(summary, &["max_dd", "max_drawdown", "max_drawdown_pct"])
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "—".to_string());

    ReportMetrics {
        pnl,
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
        assert_eq!(state.breakout_params.atr_window, 5);
        assert_eq!(state.breakout_params.k, 0.25);
        assert_eq!(
            state.breakout_params.to_json(),
            json!({ "atr_window": 5, "k": 0.25 })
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
            Some(&json!({ "atr_window": 5, "k": 0.25 }))
        );
        assert_eq!(
            req.params.get("ib"),
            Some(&json!({ "ib_mode": "both", "ib_bars": 12, "stop_r": 0.25 }))
        );

        // Update all Breakout and IB pills.
        state.set_atr_window(20);
        state.set_offset_k(0.75);
        state.set_ib_mode(IbMode::Reversal);
        state.set_ib_bars(18);
        state.set_stop_r(0.5);

        let updated = state.build_request().expect("updated request");
        assert_eq!(
            updated.params.get("breakout"),
            Some(&json!({ "atr_window": 20, "k": 0.75 }))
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
        state.set_atr_window(40);
        state.set_offset_k(1.0);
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
            Some(&json!({ "atr_window": 40, "k": 1.0 }))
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
}
