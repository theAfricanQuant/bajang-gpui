//! Open-core Home "Strategies & Reports" state machine, formatting helpers,
//! and pure `View on Chart` handoff logic.
//!
//! Uses `bajang_core::quant_sidecar::QuantSidecar` when installed; stays
//! cleanly offline with zero private dependencies when `bajang-quant` is absent.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bajang_core::quant_contract::{
    ChartPayload, CostParams, EngineRequest, EngineResponse, StrategyDescriptor, StrategyRunResult,
};
use bajang_core::quant_sidecar::{BIN_ENV_VAR, TOKEN_ENV_VAR, URL_ENV_VAR};
use bajang_data::fortress::resolve_fortress_parquet_path;
use gpui::{
    canvas, div, fill, point, prelude::*, px, relative, size, Bounds, Div, FontWeight,
    PathBuilder, Rgba,
};
use serde_json::Value;

use crate::nav_rail::AppView;
use crate::theme::{
    ACCENT, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG, NEUTRAL_FG, ROW_ALT, SCREENED_BG,
    SCREENED_FG, TEXT, UP_BG, UP_FG, WARN_BG, WARN_FG,
};

/// Canonical strategy ID for the isolated `XAUUSD`-only Gold Box strategy.
pub const GOLD_BOX_ID: &str = "gold_box";
/// Locked instrument for Gold Box.
pub const GOLD_BOX_TICKER: &str = "XAUUSD";
/// Crisp launch-card description for Gold Box.
pub const GOLD_BOX_DESCRIPTION: &str =
    "Fixed 03:05–06:05 NY+7 pre-London box on Gold (XAUUSD). OCO breakout, 1 trade/day, fixed 1% stop, 18:55 server exit. No filters.";
/// Fixed rule pills shown inside the Gold Box workspace.
pub const GOLD_BOX_RULE_PILLS: &[(&str, &str)] = &[
    ("Clock:", "NY+7"),
    ("Box:", "03:05–06:05"),
    ("Exit:", "18:55"),
    ("Stop:", "1%"),
    ("", "1 Trade/Day"),
    ("", "No Filters"),
];

/// Descriptor used to render Gold Box as a 3rd launch card alongside VB and IB.
pub fn gold_box_descriptor() -> StrategyDescriptor {
    StrategyDescriptor {
        id: GOLD_BOX_ID.to_string(),
        name: "Gold Box".to_string(),
        description: GOLD_BOX_DESCRIPTION.to_string(),
        category: "xauusd_only".to_string(),
        params_schema: serde_json::json!({}),
        overlay_kinds: vec![
            "bands".to_string(),
            "segments".to_string(),
            "markers".to_string(),
        ],
    }
}

/// Build the launch screen strategy cards from sidecar descriptors.
///
/// Preserves existing VB/IB strategies unchanged and guarantees `Gold Box`
/// appears exactly once with its locked `XAUUSD Only` metadata.
pub fn launch_screen_strategies(sidecar_list: &[StrategyDescriptor]) -> Vec<StrategyDescriptor> {
    let mut cards: Vec<StrategyDescriptor> = sidecar_list
        .iter()
        .filter(|d| classify_strategy_study(&d.id) != StudyMatch::GoldBox)
        .cloned()
        .collect();
    cards.push(gold_box_descriptor());
    cards
}

/// Status message shown on Home when no `bajang-quant` engine is configured.
pub const OFFLINE_TITLE: &str = "Quant Engine · Pro";

/// Badge label shown on the unavailable quant engine card.
pub const UNLOCK_PRO_LABEL: &str = "Unlock Pro";

/// Actionable setup hint displayed under [`OFFLINE_TITLE`].
pub fn offline_hint() -> String {
    format!(
        "Manual Chart, News Wire, 24h Dial, and ECO Calendar are completely free & standalone. \
         Running automated quant backtests (VB, IB, Gold Box) requires connecting a {URL_ENV_VAR} \
         Pro endpoint (with optional {TOKEN_ENV_VAR}) or a local {BIN_ENV_VAR} binary."
    )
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
    HlLastDay,
    HlToday,
    HlTodayReverse,
    HighestHigh,
    LowestLow,
    OpeningBar,
    OpeningGap,
    PrevBarHigh,
    PrevBarLow,
    Midpoint,
    PivotPoints,
    BollingerBands,
    Sma,
    Ema,
    MaMedian,
    EmaMedian,
}

impl BasePrice {
    pub const ALL: &'static [Self] = &[
        Self::SessionOpen,
        Self::PrevClose,
        Self::PrevHigh,
        Self::PrevLow,
        Self::HlLastDay,
        Self::HlToday,
        Self::HlTodayReverse,
        Self::HighestHigh,
        Self::LowestLow,
        Self::OpeningBar,
        Self::OpeningGap,
        Self::PrevBarHigh,
        Self::PrevBarLow,
        Self::Midpoint,
        Self::PivotPoints,
        Self::BollingerBands,
        Self::Sma,
        Self::Ema,
        Self::MaMedian,
        Self::EmaMedian,
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "session_open" => Some(Self::SessionOpen),
            "prev_close" => Some(Self::PrevClose),
            "prev_high" => Some(Self::PrevHigh),
            "prev_low" => Some(Self::PrevLow),
            "hl_last_day" => Some(Self::HlLastDay),
            "hl_today" => Some(Self::HlToday),
            "hl_today_reverse" => Some(Self::HlTodayReverse),
            "highest_high" => Some(Self::HighestHigh),
            "lowest_low" => Some(Self::LowestLow),
            "opening_bar" => Some(Self::OpeningBar),
            "opening_gap" => Some(Self::OpeningGap),
            "prev_bar_high" => Some(Self::PrevBarHigh),
            "prev_bar_low" => Some(Self::PrevBarLow),
            "midpoint" => Some(Self::Midpoint),
            "pivot_points" => Some(Self::PivotPoints),
            "bollinger_bands" => Some(Self::BollingerBands),
            "sma" => Some(Self::Sma),
            "ema" => Some(Self::Ema),
            "ma_median" => Some(Self::MaMedian),
            "ema_median" => Some(Self::EmaMedian),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionOpen => "session_open",
            Self::PrevClose => "prev_close",
            Self::PrevHigh => "prev_high",
            Self::PrevLow => "prev_low",
            Self::HlLastDay => "hl_last_day",
            Self::HlToday => "hl_today",
            Self::HlTodayReverse => "hl_today_reverse",
            Self::HighestHigh => "highest_high",
            Self::LowestLow => "lowest_low",
            Self::OpeningBar => "opening_bar",
            Self::OpeningGap => "opening_gap",
            Self::PrevBarHigh => "prev_bar_high",
            Self::PrevBarLow => "prev_bar_low",
            Self::Midpoint => "midpoint",
            Self::PivotPoints => "pivot_points",
            Self::BollingerBands => "bollinger_bands",
            Self::Sma => "sma",
            Self::Ema => "ema",
            Self::MaMedian => "ma_median",
            Self::EmaMedian => "ema_median",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SessionOpen => "Session Open",
            Self::PrevClose => "Prev Close",
            Self::PrevHigh => "Prev High",
            Self::PrevLow => "Prev Low",
            Self::HlLastDay => "Last Day H/L",
            Self::HlToday => "Today H/L",
            Self::HlTodayReverse => "Today H/L (Rev)",
            Self::HighestHigh => "Highest High",
            Self::LowestLow => "Lowest Low",
            Self::OpeningBar => "Opening Bar",
            Self::OpeningGap => "Opening Gap",
            Self::PrevBarHigh => "Prev Bar High",
            Self::PrevBarLow => "Prev Bar Low",
            Self::Midpoint => "Midpoint",
            Self::PivotPoints => "Pivot Points",
            Self::BollingerBands => "Bollinger Bands",
            Self::Sma => "SMA",
            Self::Ema => "EMA",
            Self::MaMedian => "SMA Median",
            Self::EmaMedian => "EMA Median",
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
    TrueRange,
    StddevCloses,
    ChannelWidth,
}

impl OffsetMode {
    pub const ALL: &'static [Self] = &[
        Self::Atr,
        Self::PrevRange,
        Self::Sheldon,
        Self::Crabel,
        Self::TrueRange,
        Self::StddevCloses,
        Self::ChannelWidth,
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "atr" => Some(Self::Atr),
            "prev_range" => Some(Self::PrevRange),
            "sheldon" => Some(Self::Sheldon),
            "crabel" => Some(Self::Crabel),
            "true_range" => Some(Self::TrueRange),
            "stddev_closes" => Some(Self::StddevCloses),
            "channel_width" => Some(Self::ChannelWidth),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Atr => "atr",
            Self::PrevRange => "prev_range",
            Self::Sheldon => "sheldon",
            Self::Crabel => "crabel",
            Self::TrueRange => "true_range",
            Self::StddevCloses => "stddev_closes",
            Self::ChannelWidth => "channel_width",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Atr => "ATR",
            Self::PrevRange => "Prev Range",
            Self::Sheldon => "Sheldon",
            Self::Crabel => "Crabel",
            Self::TrueRange => "True Range",
            Self::StddevCloses => "StdDev Closes",
            Self::ChannelWidth => "Channel Width",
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
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbMode {
    Breakout,
    Reversal,
    Both,
}

impl IbMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Breakout => "breakout",
            Self::Reversal => "reversal",
            Self::Both => "both",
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
#[cfg(test)]
pub fn format_stop_r_pill(stop_r: f64) -> String {
    if stop_r.abs() < f64::EPSILON {
        "0".to_string()
    } else if (stop_r - 0.5).abs() < f64::EPSILON {
        "0.5".to_string()
    } else {
        format!("{stop_r:.2}")
    }
}

/// Execution mode toggle for Home report runs (`Grid Sweep` vs `Single`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunMode {
    Single,
    #[default]
    GridSweep,
}

impl RunMode {
    pub const ALL: &'static [Self] = &[Self::GridSweep, Self::Single];

    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::GridSweep => "Grid Sweep",
        }
    }
}

/// Sort options for Home Report Cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReportSort {
    #[default]
    NpDd,
    NetPnl,
    WinRate,
    KRatio,
    Sqn,
    MaxDd,
    Trades,
}

impl ReportSort {
    pub const ALL: &'static [Self] = &[
        Self::NpDd,
        Self::NetPnl,
        Self::WinRate,
        Self::KRatio,
        Self::Sqn,
        Self::MaxDd,
        Self::Trades,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::NpDd => "NP/DD",
            Self::NetPnl => "Net PnL",
            Self::WinRate => "Win Rate",
            Self::KRatio => "K-Ratio",
            Self::Sqn => "SQN",
            Self::MaxDd => "Max DD",
            Self::Trades => "Trades",
        }
    }

    pub fn is_ascending(self) -> bool {
        matches!(self, Self::MaxDd)
    }
}

/// Equity curve window toggle (`IS Only` vs `IS + OOS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EquityView {
    IsOnly,
    #[default]
    IsPlusOos,
}

impl EquityView {
    pub const ALL: &'static [Self] = &[Self::IsOnly, Self::IsPlusOos];

    pub fn label(self) -> &'static str {
        match self {
            Self::IsOnly => "IS Only",
            Self::IsPlusOos => "IS + OOS",
        }
    }
}

/// Quick execution cost preset for the compact toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CostMode {
    #[default]
    Gross0Pt,
    Cfd1Pt,
}

impl CostMode {
    pub const ALL: &'static [Self] = &[Self::Gross0Pt, Self::Cfd1Pt];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gross0Pt => "Gross 0pt",
            Self::Cfd1Pt => "CFD 1pt",
        }
    }

    pub fn to_cost_params(self) -> CostParams {
        match self {
            Self::Gross0Pt => CostParams::default(),
            Self::Cfd1Pt => CostParams {
                spread: 0.5,
                slippage: 0.25,
                commission_per_side: 0.0,
            },
        }
    }
}

/// Preset lookback periods for the Adaptive ADX vs SMA Entry Filter.
pub const ADX_SMA_PERIODS: &[u32] = &[10, 14, 20, 30];

/// Mode for the Adaptive ADX vs SMA Entry Filter matching `bajang-quant`'s
/// `adx_sma_mode` contract (`"below"` = Coiling / quiet before breakout,
/// `"above"` = Trending / already moving).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdxSmaFilterMode {
    #[default]
    Off,
    /// `adx_sma_mode: "above"` (`ADX(N) > SMA(ADX(N), N)`).
    Above,
    /// `adx_sma_mode: "below"` (`ADX(N) < SMA(ADX(N), N)`).
    Below,
}

impl AdxSmaFilterMode {
    pub const ALL: &'static [Self] = &[Self::Off, Self::Below, Self::Above];

    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Above => Some("above"),
            Self::Below => Some("below"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Below => "Coiling",
            Self::Above => "Trending",
        }
    }
}

/// Format a plain-English label for an Adaptive ADX regime slice.
///
/// `"below"` → `"Coiling · ADX(N)"`, `"above"` → `"Trending · ADX(N)"`.
pub fn format_adx_slice_label(mode: &str, period: u32) -> String {
    match mode.trim().to_ascii_lowercase().as_str() {
        "below" | "coiling" | "falling" => format!("Coiling · ADX({period})"),
        "above" | "trending" | "rising" => format!("Trending · ADX({period})"),
        _ => format!("ADX({period})"),
    }
}

/// Extract `(AdxSmaFilterMode, period)` from a decompose slice result's `params`.
pub fn extract_adx_slice_params(result: &StrategyRunResult) -> Option<(AdxSmaFilterMode, u32)> {
    let obj = result.params.as_ref()?.as_object()?;
    let mode = obj.get("adx_sma_mode").and_then(Value::as_str).and_then(|s| {
        match s.trim().to_ascii_lowercase().as_str() {
            "below" => Some(AdxSmaFilterMode::Below),
            "above" => Some(AdxSmaFilterMode::Above),
            _ => None,
        }
    })?;
    let period = obj.get("adx_sma_period").and_then(Value::as_u64)? as u32;
    Some((mode, period))
}

/// Resolve the weekday index (`0=Mon .. 4=Fri`) for a `decompose: "dow"` card.
pub fn dow_index_for_card(result: &StrategyRunResult, fallback_idx: usize) -> Option<u8> {
    if let Some(obj) = result.params.as_ref().and_then(Value::as_object) {
        if let Some(label) = obj.get("decompose_label").and_then(Value::as_str) {
            let trimmed = label.trim().to_ascii_lowercase();
            if let Some(&(dow, _)) = WEEKDAYS
                .iter()
                .find(|(_, name)| name.to_ascii_lowercase() == trimmed)
            {
                return Some(dow);
            }
        }
        if let Some(excluded) = obj.get("exclude_dows").and_then(Value::as_array) {
            let excl_set: BTreeSet<u8> = excluded
                .iter()
                .filter_map(Value::as_u64)
                .map(|v| v as u8)
                .collect();
            let remaining: Vec<u8> = (0u8..5).filter(|d| !excl_set.contains(d)).collect();
            if remaining.len() == 1 {
                return Some(remaining[0]);
            }
        }
    }
    (fallback_idx < 5).then_some(fallback_idx as u8)
}

/// Short weekday label for `0=Mon .. 4=Fri`.
pub fn dow_label_for_index(dow: u8) -> &'static str {
    WEEKDAYS
        .iter()
        .find(|(idx, _)| *idx == dow)
        .map(|(_, label)| *label)
        .unwrap_or("—")
}

/// Lifecycle state for a single filtered test run in the Filter Lab.
#[derive(Debug, Clone, PartialEq)]
pub enum FilterRunState {
    Idle,
    Running,
    Done(Box<StrategyRunResult>),
    Error(String),
}

/// Lifecycle state for a weekday (`"dow"`) or ADX (`"adx"`) decomposition scan.
#[derive(Debug, Clone, PartialEq)]
pub enum DecomposeRunState {
    Idle,
    Running,
    Done(Vec<StrategyRunResult>),
    Error(String),
}

/// State for the focused `Picked Strategy · Filter Lab` view.
#[derive(Debug, Clone, PartialEq)]
pub struct FilterLabState {
    /// Exact unfiltered baseline card picked from the sweep grid.
    pub baseline: StrategyRunResult,
    /// Cost mode active on the sweep when this baseline card was picked.
    pub baseline_cost_mode: CostMode,
    /// Enabled trading weekdays (`0=Mon .. 4=Fri`). All 5 enabled by default.
    pub enabled_dows: [bool; 5],
    /// Adaptive ADX vs SMA filter mode (`Off`, `Below`/`Coiling`, `Above`/`Trending`).
    pub adx_sma_mode: AdxSmaFilterMode,
    /// Adaptive ADX vs SMA lookback period (`10 | 14 | 20 | 30`).
    pub adx_sma_period: u32,
    /// Execution cost preset for Filter Lab scans and runs.
    pub cost_mode: CostMode,
    /// Async state for the 5-card Trading Days decomposition scan.
    pub dow_scan_state: DecomposeRunState,
    /// Async state for the 8-card Adaptive ADX regime slice scan.
    pub adx_scan_state: DecomposeRunState,
    /// Async run state for the filtered comparison card.
    pub run_state: FilterRunState,
}

impl FilterLabState {
    pub fn new(baseline: StrategyRunResult, cost_mode: CostMode) -> Self {
        Self {
            baseline,
            baseline_cost_mode: cost_mode,
            enabled_dows: [true; 5],
            adx_sma_mode: AdxSmaFilterMode::Off,
            adx_sma_period: 14,
            cost_mode,
            dow_scan_state: DecomposeRunState::Idle,
            adx_scan_state: DecomposeRunState::Idle,
            run_state: FilterRunState::Idle,
        }
    }

    /// Returns `true` when the active Filter Lab cost mode differs from the
    /// picked baseline card's cost mode.
    pub fn is_cost_basis_changed(&self) -> bool {
        self.cost_mode != self.baseline_cost_mode
    }

    /// Returns `true` when any weekday is dropped, an ADX slice is selected,
    /// or the cost mode differs from the baseline.
    pub fn has_modifications(&self) -> bool {
        self.enabled_dows.iter().any(|&enabled| !enabled)
            || self.adx_sma_mode != AdxSmaFilterMode::Off
            || self.is_cost_basis_changed()
    }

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

    pub fn set_adx_sma_mode(&mut self, mode: AdxSmaFilterMode) {
        self.adx_sma_mode = mode;
    }

    pub fn set_adx_sma_period(&mut self, period: u32) {
        self.adx_sma_period = period;
    }

    /// Mutually exclusive ADX slice selection: clicking an already-selected
    /// slice clears the filter back to [`AdxSmaFilterMode::Off`].
    pub fn toggle_adx_slice(&mut self, mode: AdxSmaFilterMode, period: u32) {
        if self.adx_sma_mode == mode && self.adx_sma_period == period {
            self.adx_sma_mode = AdxSmaFilterMode::Off;
        } else {
            self.adx_sma_mode = mode;
            self.adx_sma_period = period;
        }
    }

    pub fn set_cost_mode(&mut self, mode: CostMode) {
        self.cost_mode = mode;
    }
}

/// Smart primary CTA label for the Filter Lab comparison run button.
pub fn filter_lab_cta_label(lab: &FilterLabState) -> &'static str {
    if matches!(lab.run_state, FilterRunState::Running) {
        return "Running…";
    }
    if lab.has_modifications() {
        "Run Filtered Test"
    } else {
        "Run Full Audit"
    }
}

fn build_locked_base_params(
    baseline: &StrategyRunResult,
    parquet_dir: Option<&Path>,
) -> BTreeMap<String, Value> {
    let mut params = BTreeMap::new();

    if let Some(obj) = baseline.params.as_ref().and_then(Value::as_object) {
        for key in [
            "base_price",
            "offset_mode",
            "k",
            "atr_window",
            "direction",
            "exit_mode",
            "max_bars",
            "weekend_exit",
        ] {
            if let Some(val) = obj.get(key) {
                params.insert(key.to_string(), val.clone());
            }
        }
    }

    params.insert("sweep".to_string(), serde_json::json!(false));

    let is_fraction = baseline
        .params
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|o| o.get("is_fraction"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v < 1.0)
        .unwrap_or(0.7);
    params.insert("is_fraction".to_string(), serde_json::json!(is_fraction));

    let mut parquet_paths = serde_json::Map::new();
    if let Some(path) = resolve_fortress_parquet_path(&baseline.ticker, parquet_dir) {
        if path.is_file() {
            parquet_paths.insert(
                baseline.ticker.clone(),
                Value::String(path.to_string_lossy().into_owned()),
            );
        }
    }
    if !parquet_paths.is_empty() {
        params.insert("parquet_paths".to_string(), Value::Object(parquet_paths));
    }

    params
}

/// Build an [`EngineRequest`] that locks the picked card's exact parameters,
/// forces `sweep: false` and `filter_stage: "filtered"`, and attaches active filters.
pub fn build_filtered_request(
    lab: &FilterLabState,
    parquet_dir: Option<&Path>,
) -> EngineRequest {
    let mut params = build_locked_base_params(&lab.baseline, parquet_dir);
    params.insert("filter_stage".to_string(), serde_json::json!("filtered"));

    let excluded = lab.exclude_dows();
    if !excluded.is_empty() {
        params.insert("exclude_dows".to_string(), serde_json::json!(excluded));
    }

    if let Some(mode_str) = lab.adx_sma_mode.as_str() {
        params.insert("adx_sma_mode".to_string(), serde_json::json!(mode_str));
        params.insert(
            "adx_sma_period".to_string(),
            serde_json::json!(lab.adx_sma_period),
        );
    }

    EngineRequest {
        tickers: vec![lab.baseline.ticker.clone()],
        strategy_ids: vec![lab.baseline.strategy_id.clone()],
        date_range: None,
        session: "utc_daily".to_string(),
        params,
        ambiguity_policy: "ohlc".to_string(),
        costs: lab.cost_mode.to_cost_params(),
        initial_cash: 100_000.0,
    }
}

/// Build an [`EngineRequest`] for weekday (`"dow"`) or ADX regime (`"adx"`)
/// decomposition with locked card params, `sweep: false`, `is_fraction`, and active costs.
pub fn build_decompose_request(
    lab: &FilterLabState,
    kind: &str,
    parquet_dir: Option<&Path>,
) -> EngineRequest {
    let mut params = build_locked_base_params(&lab.baseline, parquet_dir);
    params.insert("decompose".to_string(), serde_json::json!(kind));

    EngineRequest {
        tickers: vec![lab.baseline.ticker.clone()],
        strategy_ids: vec![lab.baseline.strategy_id.clone()],
        date_range: None,
        session: "utc_daily".to_string(),
        params,
        ambiguity_policy: "ohlc".to_string(),
        costs: lab.cost_mode.to_cost_params(),
        initial_cash: 100_000.0,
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
    pub run_mode: RunMode,
    pub cost_mode: CostMode,
    /// Cost mode that was actually used when the current sweep results were run.
    pub last_run_cost_mode: CostMode,
    pub show_manual_params: bool,
    pub ticker_dropdown_open: bool,
    pub sort_dropdown_open: bool,
    pub base_price_dropdown_open: bool,
    pub offset_mode_dropdown_open: bool,
    pub profitable_only: bool,
    pub sort_by: ReportSort,
    pub equity_view: EquityView,
    pub run_state: RunState,
    pub last_schema_version: Option<String>,
    pub picked_lab: Option<FilterLabState>,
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
            run_mode: RunMode::default(),
            cost_mode: CostMode::default(),
            last_run_cost_mode: CostMode::default(),
            show_manual_params: false,
            ticker_dropdown_open: false,
            sort_dropdown_open: false,
            base_price_dropdown_open: false,
            offset_mode_dropdown_open: false,
            profitable_only: true,
            sort_by: ReportSort::default(),
            equity_view: EquityView::default(),
            run_state: RunState::Idle,
            last_schema_version: None,
            picked_lab: None,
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
                self.strategies = SidecarLoadState::Ready(list);
            }
            Err(err) => {
                self.strategies = SidecarLoadState::Error(err);
            }
        }
    }

    /// Currently focused single strategy ID, if any.
    pub fn active_strategy(&self) -> Option<&str> {
        self.selected_strategies.iter().next().map(String::as_str)
    }

    /// Focus a single strategy workspace, clearing any previous selection.
    ///
    /// Preserves saved strategy parameter presets (`breakout_params`, `ib_params`).
    /// Resets `run_state` to `Idle` when switching to a different strategy so stale
    /// report cards from another strategy are never shown.
    pub fn focus_strategy(&mut self, id: &str) {
        let changed = self.active_strategy() != Some(id) || self.selected_strategies.len() != 1;
        self.selected_strategies.clear();
        self.selected_strategies.insert(id.to_string());
        self.close_dropdowns();
        if changed {
            self.show_manual_params = false;
            self.run_state = RunState::Idle;
            self.picked_lab = None;
        }
    }

    /// Clear active strategy focus and return to the pure 2-card launch screen.
    pub fn back_to_strategies(&mut self) {
        self.selected_strategies.clear();
        self.show_manual_params = false;
        self.close_dropdowns();
        self.picked_lab = None;
    }

    /// Open the focused Filter Lab for a picked Volatility Breakout card.
    ///
    /// Inherits `last_run_cost_mode` (the cost basis used when the sweep ran)
    /// and preserves the underlying sweep results in `self.run_state`.
    pub fn pick_card(&mut self, result: StrategyRunResult) {
        self.close_dropdowns();
        self.picked_lab = Some(FilterLabState::new(result, self.last_run_cost_mode));
    }

    /// Exit the Filter Lab and return to the swept report grid without re-running.
    pub fn clear_picked_card(&mut self) {
        self.picked_lab = None;
    }

    /// Returns `true` when a filtered test run can be started from the Filter Lab.
    pub fn can_run_filtered(&self) -> bool {
        self.sidecar_available
            && self
                .picked_lab
                .as_ref()
                .is_some_and(|lab| !matches!(lab.run_state, FilterRunState::Running))
    }

    /// Transition the Filter Lab to `Running` and return its [`EngineRequest`].
    pub fn begin_filtered_run(&mut self) -> Option<EngineRequest> {
        if !self.can_run_filtered() {
            return None;
        }
        let lab = self.picked_lab.as_mut()?;
        let req = build_filtered_request(lab, None);
        lab.run_state = FilterRunState::Running;
        Some(req)
    }

    /// Apply the result of a filtered `sidecar.run_json(&request)` call.
    pub fn apply_filtered_run_result(&mut self, result: Result<EngineResponse, String>) {
        let Some(lab) = self.picked_lab.as_mut() else {
            return;
        };
        match result {
            Ok(resp) => {
                self.last_schema_version = Some(resp.schema_version);
                if let Some(first) = resp.results.into_iter().next() {
                    lab.run_state = FilterRunState::Done(Box::new(first));
                } else {
                    lab.run_state =
                        FilterRunState::Error("Filtered run completed with no results.".to_string());
                }
            }
            Err(err) => {
                lab.run_state = FilterRunState::Error(err);
            }
        }
    }

    /// Returns `true` when a weekday decomposition scan can be started.
    pub fn can_scan_dow(&self) -> bool {
        self.sidecar_available
            && self
                .picked_lab
                .as_ref()
                .is_some_and(|lab| !matches!(lab.dow_scan_state, DecomposeRunState::Running))
    }

    /// Transition the weekday scan state to `Running` and return its [`EngineRequest`].
    pub fn begin_dow_scan(&mut self) -> Option<EngineRequest> {
        if !self.can_scan_dow() {
            return None;
        }
        let lab = self.picked_lab.as_mut()?;
        let req = build_decompose_request(lab, "dow", None);
        lab.dow_scan_state = DecomposeRunState::Running;
        Some(req)
    }

    /// Apply the result of a `decompose: "dow"` sidecar call.
    pub fn apply_dow_scan_result(&mut self, result: Result<EngineResponse, String>) {
        let Some(lab) = self.picked_lab.as_mut() else {
            return;
        };
        match result {
            Ok(resp) => {
                self.last_schema_version = Some(resp.schema_version);
                if resp.results.is_empty() {
                    lab.dow_scan_state =
                        DecomposeRunState::Error("Weekday scan returned no cards.".to_string());
                } else {
                    lab.dow_scan_state = DecomposeRunState::Done(resp.results);
                }
            }
            Err(err) => {
                lab.dow_scan_state = DecomposeRunState::Error(err);
            }
        }
    }

    /// Returns `true` when an ADX regime slice scan can be started.
    pub fn can_scan_adx(&self) -> bool {
        self.sidecar_available
            && self
                .picked_lab
                .as_ref()
                .is_some_and(|lab| !matches!(lab.adx_scan_state, DecomposeRunState::Running))
    }

    /// Transition the ADX slice scan state to `Running` and return its [`EngineRequest`].
    pub fn begin_adx_scan(&mut self) -> Option<EngineRequest> {
        if !self.can_scan_adx() {
            return None;
        }
        let lab = self.picked_lab.as_mut()?;
        let req = build_decompose_request(lab, "adx", None);
        lab.adx_scan_state = DecomposeRunState::Running;
        Some(req)
    }

    /// Apply the result of a `decompose: "adx"` sidecar call.
    pub fn apply_adx_scan_result(&mut self, result: Result<EngineResponse, String>) {
        let Some(lab) = self.picked_lab.as_mut() else {
            return;
        };
        match result {
            Ok(resp) => {
                self.last_schema_version = Some(resp.schema_version);
                if resp.results.is_empty() {
                    lab.adx_scan_state =
                        DecomposeRunState::Error("ADX slice scan returned no cards.".to_string());
                } else {
                    lab.adx_scan_state = DecomposeRunState::Done(resp.results);
                }
            }
            Err(err) => {
                lab.adx_scan_state = DecomposeRunState::Error(err);
            }
        }
    }

    /// Toggle a strategy ID in the active selection.
    #[cfg(test)]
    pub fn toggle_strategy(&mut self, id: &str) {
        if !self.selected_strategies.remove(id) {
            self.selected_strategies.insert(id.to_string());
        }
    }

    /// Toggle a ticker symbol in the active selection.
    #[cfg(test)]
    pub fn toggle_ticker(&mut self, ticker: &str) {
        if !self.selected_tickers.remove(ticker) {
            self.selected_tickers.insert(ticker.to_string());
        }
    }

    /// Currently active ticker label for the single-select dropdown button.
    pub fn active_ticker(&self) -> Option<&str> {
        self.selected_tickers.iter().next().map(String::as_str)
    }

    /// Select a single ticker from the dropdown and close the menu.
    pub fn select_single_ticker(&mut self, ticker: &str) {
        self.selected_tickers.clear();
        self.selected_tickers.insert(ticker.to_string());
        self.ticker_dropdown_open = false;
    }

    /// Toggle the ticker dropdown menu (closing other dropdowns).
    pub fn toggle_ticker_dropdown(&mut self) {
        self.ticker_dropdown_open = !self.ticker_dropdown_open;
        if self.ticker_dropdown_open {
            self.sort_dropdown_open = false;
            self.base_price_dropdown_open = false;
            self.offset_mode_dropdown_open = false;
        }
    }

    /// Toggle the sort dropdown menu (closing other dropdowns).
    pub fn toggle_sort_dropdown(&mut self) {
        self.sort_dropdown_open = !self.sort_dropdown_open;
        if self.sort_dropdown_open {
            self.ticker_dropdown_open = false;
            self.base_price_dropdown_open = false;
            self.offset_mode_dropdown_open = false;
        }
    }

    /// Toggle the Base Price dropdown menu (closing other dropdowns).
    pub fn toggle_base_price_dropdown(&mut self) {
        self.base_price_dropdown_open = !self.base_price_dropdown_open;
        if self.base_price_dropdown_open {
            self.ticker_dropdown_open = false;
            self.sort_dropdown_open = false;
            self.offset_mode_dropdown_open = false;
        }
    }

    /// Select a `Base Price` from the dropdown and close the menu.
    pub fn select_base_price(&mut self, base_price: BasePrice) {
        self.breakout_params.base_price = base_price;
        self.base_price_dropdown_open = false;
    }

    /// Toggle the Offset dropdown menu (closing other dropdowns).
    pub fn toggle_offset_mode_dropdown(&mut self) {
        self.offset_mode_dropdown_open = !self.offset_mode_dropdown_open;
        if self.offset_mode_dropdown_open {
            self.ticker_dropdown_open = false;
            self.sort_dropdown_open = false;
            self.base_price_dropdown_open = false;
        }
    }

    /// Select an `Offset` from the dropdown and close the menu.
    pub fn select_offset_mode(&mut self, offset_mode: OffsetMode) {
        self.breakout_params.offset_mode = offset_mode;
        self.offset_mode_dropdown_open = false;
    }

    /// Select a sort order from the dropdown and close the menu.
    pub fn select_sort(&mut self, sort: ReportSort) {
        self.sort_by = sort;
        self.sort_dropdown_open = false;
    }

    /// Close any open toolbar dropdowns.
    pub fn close_dropdowns(&mut self) {
        self.ticker_dropdown_open = false;
        self.sort_dropdown_open = false;
        self.base_price_dropdown_open = false;
        self.offset_mode_dropdown_open = false;
    }

    /// Returns `true` when a report run can be started.
    pub fn can_run_report(&self) -> bool {
        if !self.sidecar_available || matches!(self.run_state, RunState::Running) {
            return false;
        }
        if show_gold_box_workspace(self) {
            return true;
        }
        !self.selected_strategies.is_empty() && !self.selected_tickers.is_empty()
    }

    /// Returns `true` when at least one selected strategy is Volatility Breakout.
    #[cfg(test)]
    pub fn has_breakout_selected(&self) -> bool {
        self.selected_strategies
            .iter()
            .any(|id| classify_strategy_study(id) == StudyMatch::Breakout)
    }

    /// Returns `true` when at least one selected strategy is Initial Balance.
    #[cfg(test)]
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
    #[cfg(test)]
    pub fn set_base_price(&mut self, base_price: BasePrice) {
        self.breakout_params.base_price = base_price;
    }

    /// Set `Offset Mode` for Volatility Breakout.
    #[cfg(test)]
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
    #[cfg(test)]
    pub fn set_ib_mode(&mut self, mode: IbMode) {
        self.ib_params.ib_mode = mode;
    }

    /// Set `IB Bars` for Initial Balance.
    #[cfg(test)]
    pub fn set_ib_bars(&mut self, bars: u32) {
        self.ib_params.ib_bars = bars;
    }

    /// Set `Stop (×R)` for Initial Balance.
    #[cfg(test)]
    pub fn set_stop_r(&mut self, stop_r: f64) {
        self.ib_params.stop_r = stop_r;
    }

    /// Set `RunMode` (`Single` vs `GridSweep`).
    pub fn set_run_mode(&mut self, mode: RunMode) {
        self.run_mode = mode;
    }

    /// Set `CostMode` (`Gross 0pt` vs `CFD 1pt`).
    pub fn set_cost_mode(&mut self, mode: CostMode) {
        self.cost_mode = mode;
    }

    /// Toggle whether manual parameter pills (`Params`) are expanded.
    pub fn toggle_manual_params(&mut self) {
        self.show_manual_params = !self.show_manual_params;
        self.close_dropdowns();
    }

    /// Toggle the `Profitable Only` / `Show All` report card filter.
    pub fn set_profitable_only(&mut self, value: bool) {
        self.profitable_only = value;
    }

    /// Set `EquityView` (`IS Only` vs `IS + OOS`) for Home Report Card sparklines.
    pub fn set_equity_view(&mut self, view: EquityView) {
        self.equity_view = view;
    }

    /// Build a deterministic [`EngineRequest`] from the current selection.
    ///
    /// Emits flat top-level keys in `params` matching `bajang-quant`'s wire
    /// contract (including `"sweep": true` when [`RunMode::GridSweep`] is
    /// active and `"parquet_paths"` for selected tickers whose local Fortress
    /// M5 Parquet file exists).
    pub fn build_request(&self) -> Option<EngineRequest> {
        self.build_request_with_parquet_dir(None)
    }

    /// Build a deterministic [`EngineRequest`], optionally resolving local
    /// Fortress M5 Parquet files from `parquet_dir`.
    pub fn build_request_with_parquet_dir(&self, parquet_dir: Option<&Path>) -> Option<EngineRequest> {
        if show_gold_box_workspace(self) {
            let mut params = BTreeMap::new();
            params.insert("sweep".to_string(), serde_json::json!(false));
            params.insert("is_fraction".to_string(), serde_json::json!(0.7));

            let mut parquet_paths = serde_json::Map::new();
            if let Some(path) = resolve_fortress_parquet_path(GOLD_BOX_TICKER, parquet_dir) {
                if path.is_file() {
                    parquet_paths.insert(
                        GOLD_BOX_TICKER.to_string(),
                        Value::String(path.to_string_lossy().into_owned()),
                    );
                }
            }
            if !parquet_paths.is_empty() {
                params.insert("parquet_paths".to_string(), Value::Object(parquet_paths));
            }

            return Some(EngineRequest {
                tickers: vec![GOLD_BOX_TICKER.to_string()],
                strategy_ids: vec![GOLD_BOX_ID.to_string()],
                date_range: None,
                session: "utc_daily".to_string(),
                params,
                ambiguity_policy: "ohlc".to_string(),
                costs: CostParams::default(),
                initial_cash: 100_000.0,
            });
        }

        if self.selected_strategies.is_empty() || self.selected_tickers.is_empty() {
            return None;
        }
        let sweep = self.run_mode == RunMode::GridSweep;
        let mut params = BTreeMap::new();
        for id in &self.selected_strategies {
            let strategy_params = match classify_strategy_study(id) {
                StudyMatch::Breakout => Some(self.breakout_params.to_json()),
                StudyMatch::InitialBalance => Some(self.ib_params.to_json()),
                StudyMatch::GoldBox | StudyMatch::None => None,
            };
            if let Some(Value::Object(obj)) = strategy_params {
                for (k, v) in obj {
                    params.insert(k, v);
                }
            }
        }
        if sweep {
            params.insert("sweep".to_string(), serde_json::json!(true));
        }
        params.insert("is_fraction".to_string(), serde_json::json!(0.7));

        let mut parquet_paths = serde_json::Map::new();
        for ticker in &self.selected_tickers {
            if let Some(path) = resolve_fortress_parquet_path(ticker, parquet_dir) {
                if path.is_file() {
                    parquet_paths.insert(
                        ticker.clone(),
                        Value::String(path.to_string_lossy().into_owned()),
                    );
                }
            }
        }
        if !parquet_paths.is_empty() {
            params.insert("parquet_paths".to_string(), Value::Object(parquet_paths));
        }

        Some(EngineRequest {
            tickers: self.selected_tickers.iter().cloned().collect(),
            strategy_ids: self.selected_strategies.iter().cloned().collect(),
            date_range: None,
            session: "utc_daily".to_string(),
            params,
            ambiguity_policy: "ohlc".to_string(),
            costs: self.cost_mode.to_cost_params(),
            initial_cash: 100_000.0,
        })
    }

    /// Transition to `Running` and return the request payload to send off-thread.
    pub fn begin_run(&mut self) -> Option<EngineRequest> {
        if !self.can_run_report() {
            return None;
        }
        let req = self.build_request()?;
        self.last_run_cost_mode = if show_gold_box_workspace(self) {
            CostMode::Gross0Pt
        } else {
            self.cost_mode
        };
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

/// Returns `true` when the Home strategy runner (tickers, toggles, Run Report,
/// and reports) should be expanded. Hidden on initial launch until a strategy
/// card is opened.
pub fn should_show_runner(state: &StrategiesHomeState) -> bool {
    state.active_strategy().is_some()
}

/// Returns `true` when the dedicated `Volatility Breakout` workspace is active.
pub fn show_vb_workspace(state: &StrategiesHomeState) -> bool {
    state
        .active_strategy()
        .is_some_and(|id| classify_strategy_study(id) == StudyMatch::Breakout)
}

/// Returns `true` when the dedicated `Initial Balance` workspace is active.
pub fn show_ib_workspace(state: &StrategiesHomeState) -> bool {
    state
        .active_strategy()
        .is_some_and(|id| classify_strategy_study(id) == StudyMatch::InitialBalance)
}

/// Returns `true` when the dedicated `Gold Box` (`XAUUSD`-only) workspace is active.
pub fn show_gold_box_workspace(state: &StrategiesHomeState) -> bool {
    state
        .active_strategy()
        .is_some_and(|id| classify_strategy_study(id) == StudyMatch::GoldBox)
}

/// Returns `true` when the `Fortress M5 Terminal` 11-market IB scanner should render.
/// Only visible inside the focused `Initial Balance` workspace.
#[cfg(test)]
pub fn show_fortress_terminal(state: &StrategiesHomeState) -> bool {
    show_ib_workspace(state)
}

/// Primary action button label for the focused strategy workspace.
///
/// Uses `"Run Backtest"` on `Volatility Breakout` / `Gold Box` and `"Run Report"` on
/// `Initial Balance` (or any other strategy).
pub fn run_button_label(state: &StrategiesHomeState, is_running: bool) -> &'static str {
    if is_running {
        return "Running…";
    }
    if show_vb_workspace(state) || show_gold_box_workspace(state) {
        "Run Backtest"
    } else {
        "Run Report"
    }
}

/// Human-readable title for the currently focused strategy workspace.
pub fn active_strategy_title(state: &StrategiesHomeState) -> String {
    let Some(active_id) = state.active_strategy() else {
        return "Strategies".to_string();
    };
    if classify_strategy_study(active_id) == StudyMatch::GoldBox {
        return "Gold Box".to_string();
    }
    if let SidecarLoadState::Ready(list) = &state.strategies {
        if let Some(desc) = list.iter().find(|d| d.id == active_id) {
            return normalize_ib_terminology(&desc.name);
        }
    }
    match classify_strategy_study(active_id) {
        StudyMatch::Breakout => "Volatility Breakout".to_string(),
        StudyMatch::InitialBalance => "Initial Balance".to_string(),
        StudyMatch::GoldBox => "Gold Box".to_string(),
        StudyMatch::None => format_strategy_category_label(active_id),
    }
}

/// Normalized robustness verdict bucket for Report Card badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictKind {
    Strong,
    Acceptable,
    Screened,
    Fragile,
    Weak,
    Unknown,
}

impl VerdictKind {
    pub fn from_raw(verdict: &str) -> Self {
        match verdict.trim().to_ascii_lowercase().as_str() {
            "strong" | "pass" | "robust" => Self::Strong,
            "acceptable" | "moderate" | "ok" => Self::Acceptable,
            "screened" | "screen" => Self::Screened,
            "fragile" | "caution" | "warn" | "marginal" => Self::Fragile,
            "weak" | "fail" | "reject" | "poor" => Self::Weak,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Strong => "Strong",
            Self::Acceptable => "Acceptable",
            Self::Screened => "Screened",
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
            Self::Screened => (SCREENED_FG, SCREENED_BG),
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
    #[cfg(test)]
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

/// Maximum number of points rendered per sparkline card so GPUI never strokes
/// huge equity curves (e.g. 1M+ bar `sweep: false` runs) on every paint frame.
pub const MAX_SPARKLINE_POINTS: usize = 250;

/// Result of chronologically min/max bucket-downsampling an equity series for sparkline rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct DownsampledEquity {
    pub values: Vec<f64>,
    pub mapped_split_index: Option<usize>,
}

fn extract_equity_value_item(item: &Value) -> Option<f64> {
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
}

/// Extract finite equity values from `StrategyRunResult::equity`.
///
/// Supports `bajang-quant`'s `[{ "net_equity": ... }]` objects, `[ts, val]` pairs,
/// and plain numeric arrays.
#[allow(dead_code)]
pub fn extract_equity_values(equity: &Value) -> Vec<f64> {
    let Some(arr) = equity.as_array() else {
        return Vec::new();
    };
    arr.iter().filter_map(extract_equity_value_item).collect()
}

fn downsample_indexed<F>(
    len: usize,
    get_val: F,
    max_points: usize,
    split_index: Option<usize>,
) -> DownsampledEquity
where
    F: Fn(usize) -> Option<f64>,
{
    if len == 0 || max_points == 0 {
        return DownsampledEquity {
            values: Vec::new(),
            mapped_split_index: split_index.map(|_| 0),
        };
    }

    let split_raw = split_index.map(|s| s.min(len));

    if len <= max_points {
        let mut values = Vec::with_capacity(len);
        let mut mapped_split = 0_usize;
        for i in 0..len {
            if let Some(v) = get_val(i) {
                if split_raw.is_some_and(|s| i < s) {
                    mapped_split += 1;
                }
                values.push(v);
            }
        }
        return DownsampledEquity {
            values,
            mapped_split_index: split_raw.map(|_| mapped_split),
        };
    }

    let Some((first_idx, first_val)) = (0..len).find_map(|i| get_val(i).map(|v| (i, v))) else {
        return DownsampledEquity {
            values: Vec::new(),
            mapped_split_index: split_raw.map(|_| 0),
        };
    };
    let (last_idx, last_val) = (first_idx..len)
        .rev()
        .find_map(|i| get_val(i).map(|v| (i, v)))
        .unwrap_or((first_idx, first_val));

    if first_idx == last_idx || max_points == 1 {
        let mapped_split = split_raw.map(|s| usize::from(first_idx < s));
        return DownsampledEquity {
            values: vec![first_val],
            mapped_split_index: mapped_split,
        };
    }

    let mut values = Vec::with_capacity(max_points);
    let mut mapped_split = 0_usize;
    let mut push_point = |orig_idx: usize, val: f64| {
        if split_raw.is_some_and(|s| orig_idx < s) {
            mapped_split += 1;
        }
        values.push(val);
    };

    push_point(first_idx, first_val);

    let buckets = (max_points.saturating_sub(2)) / 2;
    let interior_start = first_idx + 1;
    let interior_len = last_idx.saturating_sub(interior_start);

    if buckets > 0 && interior_len > 0 {
        for b in 0..buckets {
            let b_start =
                interior_start + ((b as u128 * interior_len as u128) / buckets as u128) as usize;
            let b_end = interior_start
                + (((b + 1) as u128 * interior_len as u128) / buckets as u128) as usize;
            if b_start >= b_end {
                continue;
            }
            let mut min_pt: Option<(usize, f64)> = None;
            let mut max_pt: Option<(usize, f64)> = None;
            for i in b_start..b_end {
                let Some(v) = get_val(i) else {
                    continue;
                };
                if min_pt.is_none_or(|(_, mv)| v < mv) {
                    min_pt = Some((i, v));
                }
                if max_pt.is_none_or(|(_, mv)| v > mv) {
                    max_pt = Some((i, v));
                }
            }
            match (min_pt, max_pt) {
                (Some((min_i, min_v)), Some((max_i, max_v))) => {
                    if min_i == max_i {
                        push_point(min_i, min_v);
                    } else if min_i < max_i {
                        push_point(min_i, min_v);
                        push_point(max_i, max_v);
                    } else {
                        push_point(max_i, max_v);
                        push_point(min_i, min_v);
                    }
                }
                (Some((i, v)), None) | (None, Some((i, v))) => push_point(i, v),
                (None, None) => {}
            }
        }
    }

    push_point(last_idx, last_val);

    DownsampledEquity {
        values,
        mapped_split_index: split_raw.map(|_| mapped_split),
    }
}

/// Downsample finite equity values to at most `max_points` points using chronological
/// min/max bucketing so the start point, end point, and intra-bucket peaks/troughs are
/// preserved. Maps an optional `split_index` into the downsampled coordinate space.
#[allow(dead_code)]
pub fn downsample_for_sparkline(
    values: &[f64],
    max_points: usize,
    split_index: Option<usize>,
) -> DownsampledEquity {
    downsample_indexed(
        values.len(),
        |i| values.get(i).copied().filter(|v| v.is_finite()),
        max_points,
        split_index,
    )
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

/// Compute the IS/OOS split index clamped safely to `0..=len`.
///
/// Uses `explicit` when provided, otherwise falls back to `(len * 7) / 10`.
pub fn compute_is_split_index(len: usize, explicit: Option<usize>) -> usize {
    if len == 0 {
        return 0;
    }
    explicit.unwrap_or((len * 7) / 10).min(len)
}

/// Slice raw equity values down to the In-Sample portion `values[..split]`.
#[allow(dead_code)]
pub fn slice_is_equity(values: &[f64], explicit: Option<usize>) -> &[f64] {
    let split = compute_is_split_index(values.len(), explicit);
    &values[..split]
}

/// Compute the normalized `[0.0, 1.0]` X-position of the IS/OOS demarcation line.
///
/// Returns `None` when fewer than 2 points exist (no split line to draw).
/// Out-of-bounds `explicit` indices clamp safely into `[0.0, 1.0]`.
pub fn compute_split_fraction(len: usize, explicit: Option<usize>) -> Option<f32> {
    if len <= 1 {
        return None;
    }
    let split = compute_is_split_index(len, explicit).min(len - 1);
    let frac = split as f32 / (len - 1) as f32;
    Some(frac.clamp(0.0, 1.0))
}

/// Return indices of finite points that establish a strictly new running equity high.
///
/// The initial point establishes the baseline and is never counted as a new high.
/// Flat, falling, empty, and single-point curves cleanly return an empty vector.
pub fn new_equity_high_indices(values: &[f64]) -> Vec<usize> {
    let mut highs = Vec::new();
    let mut running_max: Option<f64> = None;
    for (idx, v) in values.iter().copied().filter(|v| v.is_finite()).enumerate() {
        match running_max {
            None => running_max = Some(v),
            Some(prev) if v > prev => {
                highs.push(idx);
                running_max = Some(v);
            }
            Some(_) => {}
        }
    }
    highs
}

/// Extract an optional `is_fraction` in `(0.0, 1.0)` from `StrategyRunResult::run_meta`.
pub fn extract_is_fraction(run_meta: Option<&Value>) -> Option<f64> {
    let m = run_meta?.as_object()?;
    m.get("is_fraction")
        .or_else(|| m.get("train_fraction"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v < 1.0)
}

/// Format the top-left badge label for `IS Only` sparkline views (e.g. `"IS (70%)"`).
pub fn format_is_badge_label(run_meta: Option<&Value>) -> String {
    let frac = extract_is_fraction(run_meta).unwrap_or(0.7);
    let pct = (frac * 100.0).round() as u32;
    format!("IS ({pct}%)")
}

/// Compact inline equity curve sparkline for Home Report Cards with IS/OOS support,
/// OOS background shading, new-equity-high dots, and an IS ending-equity dot.
pub fn equity_sparkline_with_meta(
    equity: &Value,
    pnl_override: Option<f64>,
    equity_view: EquityView,
    is_split_index: Option<usize>,
    run_meta: Option<&Value>,
) -> Div {
    let (downsampled, had_raw_items) = match equity.as_array() {
        Some(arr) => {
            let had_any = !arr.is_empty();
            let slice: &[Value] = match equity_view {
                EquityView::IsOnly => {
                    let split = compute_is_split_index(arr.len(), is_split_index);
                    &arr[..split]
                }
                EquityView::IsPlusOos => arr,
            };
            let split_for_downsample = match equity_view {
                EquityView::IsPlusOos => is_split_index,
                EquityView::IsOnly => None,
            };
            let ds = downsample_indexed(
                slice.len(),
                |i| extract_equity_value_item(&slice[i]),
                MAX_SPARKLINE_POINTS,
                split_for_downsample,
            );
            (ds, had_any)
        }
        None => (
            DownsampledEquity {
                values: Vec::new(),
                mapped_split_index: None,
            },
            false,
        ),
    };
    let values = &downsampled.values;
    let normalized = normalize_equity_points(values);

    let Some(curve) = normalized else {
        let msg = if equity_view == EquityView::IsOnly && had_raw_items {
            "No IS equity points"
        } else {
            "No equity curve"
        };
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
            .child(msg);
    };

    let split_frac = match equity_view {
        EquityView::IsPlusOos => {
            compute_split_fraction(curve.points.len(), downsampled.mapped_split_index)
        }
        EquityView::IsOnly => None,
    };

    let all_highs = new_equity_high_indices(values);
    let high_points: Vec<(f32, f32)> = {
        let max_dots = 36_usize;
        let step = if all_highs.len() > max_dots {
            all_highs.len().div_ceil(max_dots)
        } else {
            1
        };
        let last_high = all_highs.last().copied();
        all_highs
            .into_iter()
            .enumerate()
            .filter_map(|(pos, idx)| {
                let keep = pos % step == 0 || Some(idx) == last_high;
                keep.then(|| curve.points.get(idx).copied()).flatten()
            })
            .collect()
    };

    let is_positive = if equity_view == EquityView::IsOnly {
        curve.is_positive
    } else {
        pnl_override
            .filter(|v| v.is_finite())
            .map(|v| v >= 0.0)
            .unwrap_or(curve.is_positive)
    };
    let line_color = if is_positive { UP_FG } else { DOWN_FG };
    let is_only_mode = equity_view == EquityView::IsOnly;
    let is_badge_label = format_is_badge_label(run_meta);

    let mut container = div()
        .relative()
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
                    let right = left + w;
                    let box_top = f32::from(bounds.origin.y);
                    let box_h = f32::from(bounds.size.height);
                    let box_right = f32::from(bounds.origin.x) + f32::from(bounds.size.width);

                    // Subtle shaded background tint over the OOS region in IS + OOS mode.
                    if let Some(frac) = split_frac {
                        let split_x = (left + frac.clamp(0.0, 1.0) * w).clamp(left, right);
                        let oos_w = (box_right - split_x).max(0.0);
                        if oos_w > 0.0 {
                            window.paint_quad(fill(
                                Bounds::new(point(px(split_x), px(box_top)), size(px(oos_w), px(box_h))),
                                Rgba {
                                    r: WARN_FG.r,
                                    g: WARN_FG.g,
                                    b: WARN_FG.b,
                                    a: 0.08,
                                },
                            ));
                        }
                    }

                    // Subtle dashed start-equity reference line.
                    let base_y = top + (1.0 - curve.baseline_y.clamp(0.0, 1.0)) * h;
                    let dash_color = Rgba {
                        r: MUTED.r,
                        g: MUTED.g,
                        b: MUTED.b,
                        a: 0.45,
                    };
                    let mut x = left;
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

                    // Crisp vertical dashed IS/OOS demarcation line in IS + OOS mode.
                    if let Some(frac) = split_frac {
                        let split_x = (left + frac.clamp(0.0, 1.0) * w).clamp(left, right);
                        let split_color = Rgba {
                            r: WARN_FG.r,
                            g: WARN_FG.g,
                            b: WARN_FG.b,
                            a: 0.65,
                        };
                        let mut y = box_top + 2.0;
                        let bottom = box_top + box_h - 2.0;
                        let v_dash = 3.0_f32;
                        let v_gap = 3.0_f32;
                        while y < bottom {
                            let seg_h = (bottom - y).min(v_dash);
                            window.paint_quad(fill(
                                Bounds::new(point(px(split_x), px(y)), size(px(1.0), px(seg_h))),
                                split_color,
                            ));
                            y += v_dash + v_gap;
                        }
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

                    // New-equity-high accent dots along running peaks (with min spacing so dots never blob).
                    let high_dot_color = Rgba {
                        r: ACCENT.r,
                        g: ACCENT.g,
                        b: ACCENT.b,
                        a: 0.92,
                    };
                    let mut last_dot_x = f32::NEG_INFINITY;
                    let min_dot_spacing = 4.0_f32;
                    for &(nx, ny) in &high_points {
                        let dx = left + nx.clamp(0.0, 1.0) * w;
                        if (dx - last_dot_x).abs() < min_dot_spacing {
                            continue;
                        }
                        last_dot_x = dx;
                        let dy = top + (1.0 - ny.clamp(0.0, 1.0)) * h;
                        window.paint_quad(fill(
                            Bounds::new(point(px(dx - 1.5), px(dy - 1.5)), size(px(3.0), px(3.0))),
                            high_dot_color,
                        ));
                    }

                    // Crisp IS ending-equity dot in IS Only mode.
                    if is_only_mode {
                        if let Some(&(nx_end, ny_end)) = curve.points.last() {
                            let ex = left + nx_end.clamp(0.0, 1.0) * w;
                            let ey = top + (1.0 - ny_end.clamp(0.0, 1.0)) * h;
                            let halo = Rgba {
                                r: line_color.r,
                                g: line_color.g,
                                b: line_color.b,
                                a: 0.30,
                            };
                            window.paint_quad(fill(
                                Bounds::new(point(px(ex - 4.5), px(ey - 4.5)), size(px(9.0), px(9.0))),
                                halo,
                            ));
                            window.paint_quad(fill(
                                Bounds::new(point(px(ex - 2.5), px(ey - 2.5)), size(px(5.0), px(5.0))),
                                line_color,
                            ));
                        }
                    }
                },
            )
            .size_full(),
        );

    if is_only_mode {
        container = container.child(
            div()
                .absolute()
                .top(px(3.))
                .left(px(6.))
                .text_color(Rgba {
                    r: ACCENT.r,
                    g: ACCENT.g,
                    b: ACCENT.b,
                    a: 0.9,
                })
                .text_size(px(9.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(is_badge_label),
        );
    } else if let Some(frac) = split_frac {
        let pct = (frac * 100.0).clamp(12.0, 88.0);
        container = container
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(6.))
                    .text_color(Rgba {
                        r: MUTED.r,
                        g: MUTED.g,
                        b: MUTED.b,
                        a: 0.75,
                    })
                    .text_size(px(9.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("IS"),
            )
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(relative(pct / 100.0))
                    .pl(px(4.))
                    .text_color(Rgba {
                        r: WARN_FG.r,
                        g: WARN_FG.g,
                        b: WARN_FG.b,
                        a: 0.9,
                    })
                    .text_size(px(9.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("OOS"),
            );
    }

    container
}

/// Compact inline equity curve sparkline for Home Report Cards with IS/OOS support.
#[allow(dead_code)]
pub fn equity_sparkline_with_view(
    equity: &Value,
    pnl_override: Option<f64>,
    equity_view: EquityView,
    is_split_index: Option<usize>,
) -> Div {
    equity_sparkline_with_meta(equity, pnl_override, equity_view, is_split_index, None)
}

/// Compact inline equity curve sparkline for Home Report Cards (defaults to `IS + OOS`).
#[allow(dead_code)]
pub fn equity_sparkline(equity: &Value, pnl_override: Option<f64>) -> Div {
    equity_sparkline_with_view(equity, pnl_override, EquityView::IsPlusOos, None)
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

/// Visual tone for a metric delta badge comparing Filtered vs Unfiltered baseline.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaTone {
    Positive,
    Negative,
    Neutral,
}

/// Format style for [`compute_metric_delta`].
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaFormat {
    Money,
    PercentPoints,
    Ratio,
    Count,
}

/// Formatted delta badge comparing a Filtered metric against its Unfiltered baseline.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricDelta {
    pub label: String,
    pub tone: DeltaTone,
}

/// Raw finite numeric summary metrics used for Baseline vs Filtered delta comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RawSummaryMetrics {
    pub net_pnl: Option<f64>,
    pub win_rate_pct: Option<f64>,
    pub np_dd: Option<f64>,
    pub max_dd: Option<f64>,
    pub trades: Option<f64>,
}

/// Raw finite numeric robustness metrics used for Baseline vs Filtered delta comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RawRobustnessMetrics {
    pub k_ratio: Option<f64>,
    pub sqn: Option<f64>,
    pub dsr: Option<f64>,
}

/// Extract raw finite numeric summary metrics from a `summary` JSON object.
pub fn extract_raw_summary_metrics(summary: &Value) -> RawSummaryMetrics {
    RawSummaryMetrics {
        net_pnl: find_f64(summary, &["total_net_pnl", "net_pnl", "pnl", "total_pnl"])
            .filter(|v| v.is_finite()),
        win_rate_pct: find_f64(summary, &["win_rate", "win_rate_pct", "winrate"])
            .filter(|v| v.is_finite())
            .map(|v| if (0.0..=1.0).contains(&v) { v * 100.0 } else { v }),
        np_dd: find_f64(
            summary,
            &[
                "np_dd_ratio_net",
                "np_dd",
                "net_profit_to_max_dd",
                "recovery_factor",
                "return_over_dd",
            ],
        )
        .filter(|v| v.is_finite()),
        max_dd: find_f64(
            summary,
            &[
                "max_drawdown_net",
                "max_dd",
                "max_drawdown",
                "max_drawdown_pct",
            ],
        )
        .filter(|v| v.is_finite())
        .map(f64::abs),
        trades: find_u64(
            summary,
            &["trade_count", "trades", "num_trades", "total_trades"],
        )
        .map(|n| n as f64),
    }
}

/// Extract raw finite numeric robustness metrics from a `robustness` JSON object.
pub fn extract_raw_robustness_metrics(robustness: &Value) -> RawRobustnessMetrics {
    let core = robustness.get("core_metrics").unwrap_or(robustness);
    let get = |keys: &[&str]| {
        find_f64(core, keys)
            .or_else(|| find_f64(robustness, keys))
            .filter(|v| v.is_finite())
    };
    RawRobustnessMetrics {
        k_ratio: get(&["k_ratio"]),
        sqn: get(&["sqn"]),
        dsr: get(&["deflated_sharpe_ratio", "dsr"]),
    }
}

/// Compute a NaN-safe formatted delta badge between `baseline` and `filtered`.
///
/// Returns `None` when either value is missing or non-finite.
#[cfg(test)]
pub fn compute_metric_delta(
    baseline: Option<f64>,
    filtered: Option<f64>,
    format: DeltaFormat,
    higher_is_better: bool,
) -> Option<MetricDelta> {
    let base = baseline.filter(|v| v.is_finite())?;
    let filt = filtered.filter(|v| v.is_finite())?;
    let diff = filt - base;
    if !diff.is_finite() {
        return None;
    }

    let is_zero = diff.abs() < 1e-9;
    let tone = if is_zero {
        DeltaTone::Neutral
    } else if (diff > 0.0) == higher_is_better {
        DeltaTone::Positive
    } else {
        DeltaTone::Negative
    };

    let label = match format {
        DeltaFormat::Money => {
            if is_zero {
                "$0.00".to_string()
            } else if diff > 0.0 {
                format!("+${diff:.2}")
            } else {
                format!("-${:.2}", diff.abs())
            }
        }
        DeltaFormat::PercentPoints => {
            if is_zero {
                "0.0%".to_string()
            } else {
                format!("{diff:+.1}%")
            }
        }
        DeltaFormat::Ratio => {
            if is_zero {
                "0.00".to_string()
            } else {
                format!("{diff:+.2}")
            }
        }
        DeltaFormat::Count => {
            let rounded = diff.round() as i64;
            if rounded == 0 {
                "0".to_string()
            } else {
                format!("{rounded:+}")
            }
        }
    };

    Some(MetricDelta { label, tone })
}

/// Whether higher or lower values represent an improvement for a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricPolarity {
    HigherIsBetter,
    LowerIsBetter,
    Neutral,
}

/// Tiny directional indicator comparing a Filtered metric against its Unfiltered baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricDirection {
    Up,
    Down,
}

impl MetricDirection {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Up => "↑",
            Self::Down => "↓",
        }
    }

    pub fn color(self, polarity: MetricPolarity) -> Rgba {
        match (polarity, self) {
            (MetricPolarity::HigherIsBetter, Self::Up)
            | (MetricPolarity::LowerIsBetter, Self::Down) => UP_FG,
            (MetricPolarity::HigherIsBetter, Self::Down)
            | (MetricPolarity::LowerIsBetter, Self::Up) => DOWN_FG,
            (MetricPolarity::Neutral, _) => MUTED,
        }
    }
}

/// NaN-safe direction between `baseline` and `filtered`.
///
/// Returns `Some(Up)` when `filtered > baseline`, `Some(Down)` when `filtered < baseline`,
/// and `None` when either value is missing/non-finite or equal within [`FILTER_COMPARISON_EPS`].
pub fn compute_metric_direction(
    baseline: Option<f64>,
    filtered: Option<f64>,
) -> Option<MetricDirection> {
    let diff = finite_delta(baseline, filtered)?;
    if diff.abs() < FILTER_COMPARISON_EPS {
        None
    } else if diff > 0.0 {
        Some(MetricDirection::Up)
    } else {
        Some(MetricDirection::Down)
    }
}

/// Subtle arrow glyph rendered inline next to a Filtered metric value (no pill/box).
pub fn metric_direction_arrow(
    direction: Option<MetricDirection>,
    polarity: MetricPolarity,
) -> Option<Div> {
    let d = direction?;
    Some(
        div()
            .text_size(px(10.))
            .text_color(d.color(polarity))
            .child(d.symbol()),
    )
}

/// Delta magnitude below which two finite metric values are treated as unchanged.
const FILTER_COMPARISON_EPS: f64 = 1e-6;

/// Overall comparison verdict of a Filtered Result relative to its Baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterComparison {
    Improved,
    Mixed,
    Worse,
    Same,
}

impl FilterComparison {
    pub fn label(self) -> &'static str {
        match self {
            Self::Improved => "Improved",
            Self::Mixed => "Mixed",
            Self::Worse => "Worse",
            Self::Same => "Same",
        }
    }

    /// `(foreground, background)` badge colors using the app palette.
    pub fn colors(self) -> (Rgba, Rgba) {
        match self {
            Self::Improved => (UP_FG, UP_BG),
            Self::Mixed => (WARN_FG, WARN_BG),
            Self::Worse => (DOWN_FG, DOWN_BG),
            Self::Same => (MUTED, ROW_ALT),
        }
    }
}

fn finite_delta(base: Option<f64>, filt: Option<f64>) -> Option<f64> {
    let b = base.filter(|v| v.is_finite())?;
    let f = filt.filter(|v| v.is_finite())?;
    let d = f - b;
    d.is_finite().then_some(d)
}

/// Compare a filtered [`StrategyRunResult`] against its baseline across
/// `np_dd`, `max_dd`, `k_ratio`, and `net_pnl` with non-finite guards.
pub fn filter_comparison_verdict(
    baseline: &StrategyRunResult,
    filtered: &StrategyRunResult,
) -> FilterComparison {
    let b_sum = extract_raw_summary_metrics(&baseline.summary);
    let f_sum = extract_raw_summary_metrics(&filtered.summary);
    let b_rob = extract_raw_robustness_metrics(&baseline.robustness);
    let f_rob = extract_raw_robustness_metrics(&filtered.robustness);

    let d_np_dd = finite_delta(b_sum.np_dd, f_sum.np_dd);
    let d_max_dd = finite_delta(b_sum.max_dd, f_sum.max_dd);
    let d_net_pnl = finite_delta(b_sum.net_pnl, f_sum.net_pnl);
    let d_k_ratio = finite_delta(b_rob.k_ratio, f_rob.k_ratio);

    let deltas = [d_np_dd, d_max_dd, d_net_pnl, d_k_ratio];
    let mut any_present = false;
    let mut all_within_eps = true;
    for d in deltas.into_iter().flatten() {
        any_present = true;
        if d.abs() >= FILTER_COMPARISON_EPS {
            all_within_eps = false;
        }
    }
    if any_present && all_within_eps {
        return FilterComparison::Same;
    }
    if !any_present {
        return FilterComparison::Mixed;
    }

    let eps = FILTER_COMPARISON_EPS;
    let np_dd_up = d_np_dd.is_some_and(|d| d > eps);
    let np_dd_down = d_np_dd.is_some_and(|d| d < -eps);
    let max_dd_not_worse = d_max_dd.is_some_and(|d| d <= eps);
    let max_dd_worse = d_max_dd.is_some_and(|d| d > eps);
    let k_ratio_up = d_k_ratio.is_some_and(|d| d > eps);
    let net_pnl_up = d_net_pnl.is_some_and(|d| d > eps);
    let net_pnl_down = d_net_pnl.is_some_and(|d| d < -eps);

    if np_dd_up && max_dd_not_worse && (k_ratio_up || net_pnl_up) {
        FilterComparison::Improved
    } else if np_dd_down && (net_pnl_down || max_dd_worse) {
        FilterComparison::Worse
    } else {
        FilterComparison::Mixed
    }
}

/// Primary comparison verdict badge rendered next to the Filtered Result title.
pub fn filter_comparison_badge(comparison: FilterComparison) -> Div {
    let (fg, bg) = comparison.colors();
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(bg)
        .border_1()
        .border_color(fg)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .whitespace_nowrap()
        .child(comparison.label())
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
    GoldBox,
    None,
}

/// Classify a sidecar `strategy_id` into the existing Chart study mode.
pub fn classify_strategy_study(strategy_id: &str) -> StudyMatch {
    let id = strategy_id.trim().to_ascii_lowercase();
    if id == GOLD_BOX_ID || id.starts_with("gold_box_") || id.starts_with("gold-box") {
        return StudyMatch::GoldBox;
    }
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

/// Human-readable strategy title for display headers and snapshot strips.
pub fn strategy_display_label(strategy_id: &str) -> String {
    match classify_strategy_study(strategy_id) {
        StudyMatch::Breakout => "Volatility Breakout".to_string(),
        StudyMatch::InitialBalance => "Initial Balance".to_string(),
        StudyMatch::GoldBox => "Gold Box".to_string(),
        StudyMatch::None => format_strategy_category_label(strategy_id),
    }
}

/// Format active trading weekdays by inverting `params.exclude_dows` (`0=Mon..4=Fri`).
///
/// Returns `"All Days"` when `exclude_dows` is absent or empty, and `"No Days"`
/// safely when every weekday is excluded.
pub fn active_days_label(params: Option<&Value>) -> String {
    let Some(arr) = params
        .and_then(Value::as_object)
        .and_then(|o| o.get("exclude_dows"))
        .and_then(Value::as_array)
    else {
        return "All Days".to_string();
    };
    let excluded: BTreeSet<u8> = arr
        .iter()
        .filter_map(Value::as_u64)
        .filter_map(|d| u8::try_from(d).ok())
        .filter(|d| *d < 5)
        .collect();
    if excluded.is_empty() {
        return "All Days".to_string();
    }
    let active: Vec<&'static str> = WEEKDAYS
        .iter()
        .filter(|(d, _)| !excluded.contains(d))
        .map(|(_, name)| *name)
        .collect();
    if active.is_empty() {
        "No Days".to_string()
    } else {
        active.join(", ")
    }
}

/// Format the active Adaptive ADX filter label from `params`, if enabled.
///
/// Returns e.g. `"Trending · ADX(14)"` or `"Coiling · ADX(10)"`.
pub fn adx_filter_label(params: Option<&Value>) -> Option<String> {
    let obj = params?.as_object()?;
    let mode = obj.get("adx_sma_mode").and_then(Value::as_str)?;
    let normalized = mode.trim().to_ascii_lowercase();
    let is_active = matches!(
        normalized.as_str(),
        "above" | "below" | "trending" | "coiling" | "rising" | "falling"
    );
    if !is_active {
        return None;
    }
    if let Some(period) = obj.get("adx_sma_period").and_then(Value::as_u64) {
        Some(format_adx_slice_label(&normalized, period as u32))
    } else {
        let label = match normalized.as_str() {
            "below" | "coiling" | "falling" => "Coiling",
            _ => "Trending",
        };
        Some(label.to_string())
    }
}

fn format_cost_components(spread: f64, slippage: f64, comm: f64) -> String {
    if spread.abs() < f64::EPSILON && slippage.abs() < f64::EPSILON && comm.abs() < f64::EPSILON {
        "Gross 0pt".to_string()
    } else if (spread - 0.5).abs() < 1e-6
        && (slippage - 0.25).abs() < 1e-6
        && comm.abs() < 1e-6
    {
        "CFD 1pt".to_string()
    } else if comm.abs() < f64::EPSILON {
        format!("{spread}sp / {slippage}sl")
    } else {
        format!("{spread} / {comm} / {slippage}")
    }
}

/// Derive the execution cost provenance label from `run_meta`, falling back to
/// `fallback_cost_mode` only when `run_meta` carries no cost metadata.
pub fn derive_cost_label(
    run_meta: Option<&Value>,
    fallback_cost_mode: Option<CostMode>,
) -> Option<String> {
    if let Some(m) = run_meta.and_then(Value::as_object) {
        if let Some(costs_val) = m.get("costs") {
            if let Some(s) = costs_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
            if let Some(co) = costs_val.as_object() {
                let spread = co.get("spread").and_then(Value::as_f64).unwrap_or(0.0);
                let comm = co
                    .get("commission_per_side")
                    .or_else(|| co.get("commission"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let slip = co.get("slippage").and_then(Value::as_f64).unwrap_or(0.0);
                return Some(format_cost_components(spread, slip, comm));
            }
        }
        let has_flat_cost = m.contains_key("spread")
            || m.contains_key("slippage")
            || m.contains_key("commission_per_side")
            || m.contains_key("commission");
        if has_flat_cost {
            let spread = m.get("spread").and_then(Value::as_f64).unwrap_or(0.0);
            let comm = m
                .get("commission_per_side")
                .or_else(|| m.get("commission"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let slip = m.get("slippage").and_then(Value::as_f64).unwrap_or(0.0);
            return Some(format_cost_components(spread, slip, comm));
        }
    }
    fallback_cost_mode.map(|c| c.label().to_string())
}

/// Derive `"Filtered"` or `"Unfiltered"` strictly from `params`.
pub fn derive_filter_stage(params: Option<&Value>) -> String {
    if let Some(stage) = extract_filter_stage_label(params) {
        return stage;
    }
    let has_excl = params
        .and_then(Value::as_object)
        .and_then(|o| o.get("exclude_dows"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if has_excl || adx_filter_label(params).is_some() {
        "Filtered".to_string()
    } else {
        "Unfiltered".to_string()
    }
}

fn non_placeholder_metric(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed != "—").then_some(value)
}

/// Lightweight, read-only snapshot of a selected strategy result shown above
/// the Chart canvas after clicking **View on Chart**.
///
/// Holds no `StrategyRunResult`, equity curve, or trade list so rendering the
/// Chart view never clones heavy backtest payloads.
#[derive(Debug, Clone, PartialEq)]
pub struct QuantChartSnapshot {
    pub strategy_id: String,
    pub strategy_label: String,
    pub ticker: String,
    pub params: Option<Value>,
    pub verdict: String,
    pub filter_stage: String,
    pub active_days_label: String,
    pub adx_filter_label: Option<String>,
    pub cost_label: Option<String>,
    pub net_pnl: Option<String>,
    pub net_pnl_value: Option<f64>,
    pub np_dd: Option<String>,
    pub win_rate: Option<String>,
    pub max_dd: Option<String>,
    pub trades: Option<String>,
}

impl QuantChartSnapshot {
    pub fn from_result(result: &StrategyRunResult, fallback_cost_mode: Option<CostMode>) -> Self {
        let metrics = extract_report_metrics(&result.summary);
        Self {
            strategy_id: result.strategy_id.clone(),
            strategy_label: strategy_display_label(&result.strategy_id),
            ticker: result.ticker.clone(),
            params: result.params.clone(),
            verdict: result.verdict.clone(),
            filter_stage: derive_filter_stage(result.params.as_ref()),
            active_days_label: active_days_label(result.params.as_ref()),
            adx_filter_label: adx_filter_label(result.params.as_ref()),
            cost_label: derive_cost_label(result.run_meta.as_ref(), fallback_cost_mode),
            net_pnl: non_placeholder_metric(metrics.pnl),
            net_pnl_value: metrics.pnl_value,
            np_dd: non_placeholder_metric(metrics.np_dd),
            win_rate: non_placeholder_metric(metrics.win_rate),
            max_dd: non_placeholder_metric(metrics.max_dd),
            trades: non_placeholder_metric(metrics.trades),
        }
    }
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
    pub snapshot: QuantChartSnapshot,
}

fn payload_is_empty(payload: &ChartPayload) -> bool {
    payload.segments.is_empty()
        && payload.bands.is_empty()
        && payload.markers.is_empty()
        && payload.series.is_empty()
}

/// Pure, unit-testable helper computing the state transition when the user
/// clicks **View on Chart** on a report card, with an optional fallback cost
/// basis when `run_meta` omits cost details.
pub fn build_chart_handoff_with_cost(
    result: &StrategyRunResult,
    available_symbols: &[&str],
    fallback_cost_mode: Option<CostMode>,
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
        snapshot: QuantChartSnapshot::from_result(result, fallback_cost_mode),
    }
}

/// Pure, unit-testable helper computing the state transition when the user
/// clicks **View on Chart** on a report card.
#[cfg(test)]
pub fn build_chart_handoff(
    result: &StrategyRunResult,
    available_symbols: &[&str],
) -> ChartHandoff {
    build_chart_handoff_with_cost(result, available_symbols, None)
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

/// Secondary, muted robustness verdict badge so a primary comparison badge reads first.
pub fn verdict_badge_muted(verdict: &str) -> Div {
    let kind = VerdictKind::from_raw(verdict);
    div()
        .px_1p5()
        .py_0p5()
        .rounded_md()
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(MUTED)
        .whitespace_nowrap()
        .child(kind.label())
}

/// Clean dark `Unlock Pro` card rendered when [`bajang_core::quant_sidecar::QuantTransport::Unavailable`].
pub fn offline_card() -> Div {
    div()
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
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(ACCENT))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(TEXT)
                                .child(OFFLINE_TITLE),
                        ),
                )
                .child(
                    div()
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .bg(WARN_BG)
                        .border_1()
                        .border_color(BORDER)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(WARN_FG)
                        .whitespace_nowrap()
                        .child(UNLOCK_PRO_LABEL),
                ),
        )
        .child(
            div()
                .text_xs()
                .line_height(px(18.))
                .text_color(MUTED)
                .child(offline_hint()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .pt_1()
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER)
                        .text_xs()
                        .text_color(TEXT)
                        .child(format!("{URL_ENV_VAR} + {TOKEN_ENV_VAR}")),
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
                        .text_color(TEXT)
                        .child(format!("or {BIN_ENV_VAR}")),
                ),
        )
}

/// Format a compact chip list summarizing a report card's exact parameters.
///
/// Falls back gracefully to a clean strategy label when `params` is `None`.
#[cfg(test)]
pub fn format_param_chips(strategy_id: &str, params: Option<&Value>) -> Vec<String> {
    let fallback_label = || -> String {
        match classify_strategy_study(strategy_id) {
            StudyMatch::Breakout => "Volatility Breakout".to_string(),
            StudyMatch::InitialBalance => "Initial Balance".to_string(),
            StudyMatch::GoldBox => "Gold Box".to_string(),
            StudyMatch::None => format_strategy_category_label(strategy_id),
        }
    };

    let Some(obj) = params.and_then(Value::as_object) else {
        return vec![fallback_label()];
    };

    let mut chips = Vec::new();
    let is_breakout = classify_strategy_study(strategy_id) == StudyMatch::Breakout
        || obj.contains_key("base_price")
        || obj.contains_key("offset_mode");
    let is_ib = classify_strategy_study(strategy_id) == StudyMatch::InitialBalance
        || obj.contains_key("ib_mode")
        || obj.contains_key("ib_bars");

    if is_breakout {
        let mut parts = Vec::new();
        if let Some(base) = obj.get("base_price").and_then(Value::as_str) {
            let label = match BasePrice::from_id(base) {
                Some(bp) => bp.label().to_string(),
                None => format_strategy_category_label(base),
            };
            parts.push(label);
        }
        if let Some(mode) = obj.get("offset_mode").and_then(Value::as_str) {
            let label = match OffsetMode::from_id(mode) {
                Some(OffsetMode::Atr) => match obj.get("atr_window").and_then(Value::as_u64) {
                    Some(w) => format!("ATR({w})"),
                    None => "ATR".to_string(),
                },
                Some(om) => om.label().to_string(),
                None => format_strategy_category_label(mode),
            };
            parts.push(label);
        }
        if let Some(k) = obj.get("k").and_then(Value::as_f64).filter(|v| v.is_finite()) {
            parts.push(format!("k={k:.2}"));
        }
        if let Some(dir) = obj.get("direction").and_then(Value::as_str) {
            let label = match dir {
                "both" => "Both",
                "long" => "Long",
                "short" => "Short",
                other => other,
            };
            parts.push(label.to_string());
        }
        if let Some(exit) = obj.get("exit_mode").and_then(Value::as_str) {
            let label = match exit {
                "eod" => "EOD".to_string(),
                "max_bars" => match obj.get("max_bars").and_then(Value::as_u64) {
                    Some(bars) => format!("Max {bars}b"),
                    None => "Max Bars".to_string(),
                },
                other => format_strategy_category_label(other),
            };
            parts.push(label);
        }
        if obj.get("weekend_exit").and_then(Value::as_bool) == Some(true) {
            parts.push("Wknd Exit".to_string());
        }
        if !parts.is_empty() {
            chips.push(parts.join(" · "));
        } else {
            chips.push(fallback_label());
        }
    } else if is_ib {
        let mut parts = Vec::new();
        if let Some(mode) = obj.get("ib_mode").and_then(Value::as_str) {
            let label = match mode {
                "breakout" => "IB Breakout",
                "reversal" => "IB Reversal",
                "both" => "IB Both",
                other => other,
            };
            parts.push(label.to_string());
        }
        if let Some(bars) = obj.get("ib_bars").and_then(Value::as_u64) {
            parts.push(format!("{bars} bars"));
        }
        if let Some(stop) = obj.get("stop_r").and_then(Value::as_f64).filter(|v| v.is_finite()) {
            if stop.abs() < f64::EPSILON {
                parts.push("Stop 0R".to_string());
            } else {
                parts.push(format!("Stop {stop:.2}R"));
            }
        }
        if !parts.is_empty() {
            chips.push(parts.join(" · "));
        } else {
            chips.push(fallback_label());
        }
    } else {
        chips.push(fallback_label());
    }

    if let Some(stage) = obj.get("filter_stage").and_then(Value::as_str) {
        match stage {
            "unfiltered" => chips.push("Unfiltered".to_string()),
            "filtered" => chips.push("Filtered".to_string()),
            other => chips.push(format_strategy_category_label(other)),
        }
    }

    if let Some(arr) = obj.get("exclude_dows").and_then(Value::as_array) {
        let day_names: Vec<&'static str> = arr
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|d| match d {
                0 => Some("Mon"),
                1 => Some("Tue"),
                2 => Some("Wed"),
                3 => Some("Thu"),
                4 => Some("Fri"),
                5 => Some("Sat"),
                6 => Some("Sun"),
                _ => None,
            })
            .collect();
        if !day_names.is_empty() {
            chips.push(format!("Excl: {}", day_names.join(", ")));
        }
    }

    chips
}

/// Extract numeric sort key for a [`StrategyRunResult`] according to [`ReportSort`].
///
/// Non-finite (`NaN`, `±inf`) and missing values return `None` so callers always
/// sort them cleanly to the end.
fn sort_key_for_result(result: &StrategyRunResult, sort: ReportSort) -> Option<f64> {
    let core = result.robustness.get("core_metrics").unwrap_or(&result.robustness);
    match sort {
        ReportSort::NpDd => find_f64(
            &result.summary,
            &[
                "np_dd_ratio_net",
                "np_dd",
                "net_profit_to_max_dd",
                "recovery_factor",
                "return_over_dd",
            ],
        )
        .filter(|v| v.is_finite()),
        ReportSort::NetPnl => {
            find_f64(&result.summary, &["total_net_pnl", "net_pnl", "pnl", "total_pnl"])
                .filter(|v| v.is_finite())
        }
        ReportSort::WinRate => {
            find_f64(&result.summary, &["win_rate", "win_rate_pct", "winrate"])
                .filter(|v| v.is_finite())
                .map(|v| if (0.0..=1.0).contains(&v) { v * 100.0 } else { v })
        }
        ReportSort::KRatio => find_f64(core, &["k_ratio"])
            .or_else(|| find_f64(&result.robustness, &["k_ratio"]))
            .filter(|v| v.is_finite()),
        ReportSort::Sqn => find_f64(core, &["sqn"])
            .or_else(|| find_f64(&result.robustness, &["sqn"]))
            .filter(|v| v.is_finite()),
        ReportSort::MaxDd => find_f64(
            &result.summary,
            &[
                "max_drawdown_net",
                "max_dd",
                "max_drawdown",
                "max_drawdown_pct",
            ],
        )
        .filter(|v| v.is_finite())
        .map(f64::abs),
        ReportSort::Trades => find_u64(
            &result.summary,
            &["trade_count", "trades", "num_trades", "total_trades"],
        )
        .map(|n| n as f64),
    }
}

/// Sort report results stably by `sort`, preserving original indices for IDs and ties.
///
/// Missing and `NaN`/infinite values always sort last regardless of direction.
pub fn sort_report_results(
    results: &[StrategyRunResult],
    sort: ReportSort,
) -> Vec<(usize, &StrategyRunResult)> {
    let mut indexed: Vec<(usize, &StrategyRunResult)> = results.iter().enumerate().collect();
    let asc = sort.is_ascending();
    indexed.sort_by(|(idx_a, a), (idx_b, b)| {
        let ord = match (sort_key_for_result(a, sort), sort_key_for_result(b, sort)) {
            (Some(va), Some(vb)) => {
                if asc {
                    va.total_cmp(&vb)
                } else {
                    vb.total_cmp(&va)
                }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        ord.then_with(|| idx_a.cmp(idx_b))
    });
    indexed
}

/// Filtered and sorted report results plus counts for the status label.
#[derive(Debug, Clone)]
pub struct FilteredReports<'a> {
    pub items: Vec<(usize, &'a StrategyRunResult)>,
    pub shown: usize,
    pub total: usize,
}

/// Returns `true` when a report card has strictly positive net PnL (`> 0.0`).
pub fn is_profitable_result(result: &StrategyRunResult) -> bool {
    extract_report_metrics(&result.summary)
        .pnl_value
        .is_some_and(|v| v > 0.0)
}

/// Sort report results stably by `sort` and optionally keep only profitable cards.
///
/// Original result indices are preserved for deterministic widget IDs.
pub fn filter_and_sort_reports<'a>(
    results: &'a [StrategyRunResult],
    sort: ReportSort,
    profitable_only: bool,
) -> FilteredReports<'a> {
    let total = results.len();
    let sorted = sort_report_results(results, sort);
    let items: Vec<(usize, &'a StrategyRunResult)> = if profitable_only {
        sorted
            .into_iter()
            .filter(|(_, r)| is_profitable_result(r))
            .collect()
    } else {
        sorted
    };
    let shown = items.len();
    FilteredReports {
        items,
        shown,
        total,
    }
}

/// Subtle count label shown next to the report filter controls.
#[cfg(test)]
pub fn format_report_count_label(shown: usize, total: usize, profitable_only: bool) -> String {
    if profitable_only {
        format!("Showing {shown} profitable of {total} tested")
    } else {
        format!("Showing all {total} tested")
    }
}

/// Compact count label shown next to the single `Profitable Only` toggle pill.
pub fn format_compact_count_label(shown: usize, total: usize, profitable_only: bool) -> String {
    if profitable_only {
        format!("{shown} of {total} profitable")
    } else {
        format!("{total} tested")
    }
}

/// Message shown when `Profitable Only` hides every tested combination.
pub fn empty_profitable_message(total: usize) -> String {
    format!(
        "No profitable strategies in this sweep — click Show All to inspect all {total} tested combinations."
    )
}

/// Visual tone for a labeled parameter pill on a report card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamPillTone {
    Param,
    Warning,
}

/// Structured labeled parameter pill rendered on a Home report card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamPill {
    pub key: Option<&'static str>,
    pub value: String,
    pub tone: ParamPillTone,
}

impl ParamPill {
    fn labeled(key: &'static str, value: impl Into<String>) -> Self {
        Self {
            key: Some(key),
            value: value.into(),
            tone: ParamPillTone::Param,
        }
    }

    fn plain(value: impl Into<String>) -> Self {
        Self {
            key: None,
            value: value.into(),
            tone: ParamPillTone::Param,
        }
    }

    fn warning(value: impl Into<String>) -> Self {
        Self {
            key: None,
            value: value.into(),
            tone: ParamPillTone::Warning,
        }
    }
}

/// Extract the stage label (`"Unfiltered"` / `"Filtered"`) from a result's `params`.
///
/// Unknown stage strings are ignored so arbitrary values are never echoed as badges.
pub fn extract_filter_stage_label(params: Option<&Value>) -> Option<String> {
    let stage = params
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("filter_stage"))
        .and_then(Value::as_str)?;
    match stage.trim().to_ascii_lowercase().as_str() {
        "unfiltered" => Some("Unfiltered".to_string()),
        "filtered" => Some("Filtered".to_string()),
        _ => None,
    }
}

/// Compact stage pill (`Unfiltered` / `Filtered`) rendered alongside the verdict badge.
pub fn filter_stage_badge(params: Option<&Value>) -> Option<Div> {
    let label = extract_filter_stage_label(params)?;
    let (fg, bg) = if label == "Filtered" {
        (WARN_FG, WARN_BG)
    } else {
        (NEUTRAL_FG, NEUTRAL_BG)
    };
    Some(
        div()
            .px_2()
            .py_0p5()
            .rounded_md()
            .bg(bg)
            .border_1()
            .border_color(BORDER)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .whitespace_nowrap()
            .child(label),
    )
}

/// Format structured labeled parameter pills for a report card from `params`.
///
/// Always derives values from the `params` emitted by `bajang-quant` (never guesses).
/// Falls back cleanly to the strategy label when `params` is `None`.
pub fn format_param_pills(strategy_id: &str, params: Option<&Value>) -> Vec<ParamPill> {
    let fallback_label = || -> String {
        match classify_strategy_study(strategy_id) {
            StudyMatch::Breakout => "Volatility Breakout".to_string(),
            StudyMatch::InitialBalance => "Initial Balance".to_string(),
            StudyMatch::GoldBox => "Gold Box".to_string(),
            StudyMatch::None => format_strategy_category_label(strategy_id),
        }
    };

    if classify_strategy_study(strategy_id) == StudyMatch::GoldBox {
        return vec![
            ParamPill::labeled("Clock:", "NY+7"),
            ParamPill::labeled("Box:", "03:05–06:05"),
            ParamPill::labeled("Exit:", "18:55"),
            ParamPill::labeled("Stop:", "1%"),
            ParamPill::plain("1/Day"),
        ];
    }

    let Some(obj) = params.and_then(Value::as_object) else {
        return vec![ParamPill::plain(fallback_label())];
    };

    let mut pills = Vec::new();
    let study = classify_strategy_study(strategy_id);
    let is_breakout = study == StudyMatch::Breakout;
    let is_ib = study == StudyMatch::InitialBalance;

    if is_breakout {
        if let Some(base) = obj.get("base_price").and_then(Value::as_str) {
            let label = match BasePrice::from_id(base) {
                Some(bp) => bp.label().to_string(),
                None => format_strategy_category_label(base),
            };
            pills.push(ParamPill::labeled("Base:", label));
        }
        if let Some(mode) = obj.get("offset_mode").and_then(Value::as_str) {
            let label = match OffsetMode::from_id(mode) {
                Some(OffsetMode::Atr) => match obj.get("atr_window").and_then(Value::as_u64) {
                    Some(w) => format!("ATR({w})"),
                    None => "ATR".to_string(),
                },
                Some(om) => om.label().to_string(),
                None => format_strategy_category_label(mode),
            };
            pills.push(ParamPill::labeled("Offset:", label));
        }
        if let Some(k) = obj.get("k").and_then(Value::as_f64).filter(|v| v.is_finite()) {
            pills.push(ParamPill::labeled("k:", format!("{k:.2}")));
        }
        if let Some(dir) = obj.get("direction").and_then(Value::as_str) {
            let label = match dir {
                "both" => "Both",
                "long" => "Long",
                "short" => "Short",
                other => other,
            };
            pills.push(ParamPill::labeled("Dir:", label));
        }
        if let Some(exit) = obj.get("exit_mode").and_then(Value::as_str) {
            let label = match exit {
                "eod" => "EOD".to_string(),
                "max_bars" => match obj.get("max_bars").and_then(Value::as_u64) {
                    Some(bars) => format!("Max {bars} bars"),
                    None => "Max Bars".to_string(),
                },
                other => format_strategy_category_label(other),
            };
            pills.push(ParamPill::labeled("Exit:", label));
        } else if let Some(bars) = obj.get("max_bars").and_then(Value::as_u64) {
            pills.push(ParamPill::labeled("Max Bars:", bars.to_string()));
        }
        if obj.get("weekend_exit").and_then(Value::as_bool) == Some(true) {
            pills.push(ParamPill::plain("Weekend Exit"));
        }
    } else if is_ib {
        if let Some(mode) = obj.get("ib_mode").and_then(Value::as_str) {
            let label = match mode {
                "breakout" => "Breakout",
                "reversal" => "Reversal",
                "both" => "Both",
                other => other,
            };
            pills.push(ParamPill::labeled("Mode:", label));
        }
        if let Some(bars) = obj.get("ib_bars").and_then(Value::as_u64) {
            pills.push(ParamPill::labeled("IB:", format!("{bars} bars")));
        }
        if let Some(stop) = obj.get("stop_r").and_then(Value::as_f64).filter(|v| v.is_finite()) {
            let label = if stop.abs() < f64::EPSILON {
                "0R".to_string()
            } else {
                format!("{stop:.2}R")
            };
            pills.push(ParamPill::labeled("Stop:", label));
        }
    }

    if pills.is_empty() {
        pills.push(ParamPill::plain(fallback_label()));
    }

    if let Some(arr) = obj.get("exclude_dows").and_then(Value::as_array) {
        let day_names: Vec<&'static str> = arr
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|d| match d {
                0 => Some("Mon"),
                1 => Some("Tue"),
                2 => Some("Wed"),
                3 => Some("Thu"),
                4 => Some("Fri"),
                5 => Some("Sat"),
                6 => Some("Sun"),
                _ => None,
            })
            .collect();
        if !day_names.is_empty() {
            pills.push(ParamPill::warning(format!("Excl: {}", day_names.join(", "))));
        }
    }

    pills
}

/// Format an integer with comma thousands separators (e.g. `1001089` -> `"1,001,089"`).
fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Format initial cash compactly (e.g. `100000.0` -> `"$100k"`).
fn format_initial_cash(cash: f64) -> String {
    if !cash.is_finite() {
        return "—".to_string();
    }
    if cash >= 1_000_000.0 {
        let m = cash / 1_000_000.0;
        if (m.fract()).abs() < 1e-6 {
            format!("${m:.0}M")
        } else {
            format!("${m:.1}M")
        }
    } else if cash >= 1_000.0 {
        let k = cash / 1_000.0;
        if (k.fract()).abs() < 1e-6 {
            format!("${k:.0}k")
        } else {
            format!("${k:.1}k")
        }
    } else {
        format!("${cash:.0}")
    }
}

/// Extract a 4-digit year prefix from an ISO timestamp/date string if present.
fn extract_year(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    if trimmed.len() >= 4 && trimmed.as_bytes()[..4].iter().all(|b| b.is_ascii_digit()) {
        Some(&trimmed[..4])
    } else {
        None
    }
}

/// Extracted summary of backtest assumptions displayed above the report grid.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BacktestAssumptions {
    pub items: Vec<(&'static str, String)>,
    pub data_source: Option<String>,
    pub warning: Option<String>,
}

/// Build display-ready backtest assumptions from a slice of run results.
///
/// Uses optional `run_meta`, `data_source`, and `warning` when emitted by
/// `bajang-quant`. When `run_meta` is absent (older sidecar binary), falls
/// back gracefully to known facts without ever showing `Unknown`.
pub fn extract_backtest_assumptions(results: &[StrategyRunResult]) -> BacktestAssumptions {
    let meta = results.iter().find_map(|r| r.run_meta.as_ref().and_then(Value::as_object));
    let data_source = results
        .iter()
        .find_map(|r| r.data_source.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(ToOwned::to_owned);
    let warning = results
        .iter()
        .find_map(|r| r.warning.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(ToOwned::to_owned);

    let mut items: Vec<(&'static str, String)> = Vec::new();

    if let Some(m) = meta {
        if let Some(bars) = m
            .get("bars")
            .or_else(|| m.get("bar_count"))
            .or_else(|| m.get("num_bars"))
            .or_else(|| m.get("n_bars"))
            .or_else(|| m.get("total_bars"))
            .and_then(Value::as_u64)
        {
            items.push(("Bars", format_with_commas(bars)));
        }

        if let Some(period) = m.get("period").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            items.push(("Period", period.to_string()));
        } else {
            let start = m
                .get("start")
                .or_else(|| m.get("date_start"))
                .or_else(|| m.get("first_ts"))
                .and_then(Value::as_str);
            let end = m
                .get("end")
                .or_else(|| m.get("date_end"))
                .or_else(|| m.get("last_ts"))
                .and_then(Value::as_str);
            if let (Some(s), Some(e)) = (start, end) {
                let sy = extract_year(s).unwrap_or(s);
                let ey = extract_year(e).unwrap_or(e);
                items.push(("Period", format!("{sy}–{ey}")));
            }
        }

        if let Some(session) = m
            .get("session")
            .or_else(|| m.get("session_mode"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            items.push(("Session", session.to_string()));
        }

        if let Some(costs_val) = m.get("costs") {
            if let Some(s) = costs_val.as_str().filter(|s| !s.is_empty()) {
                items.push(("Costs", s.to_string()));
            } else if let Some(co) = costs_val.as_object() {
                let spread = co.get("spread").and_then(Value::as_f64).unwrap_or(0.0);
                let comm = co
                    .get("commission_per_side")
                    .or_else(|| co.get("commission"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let slip = co.get("slippage").and_then(Value::as_f64).unwrap_or(0.0);
                if spread != 0.0 || comm != 0.0 || slip != 0.0 {
                    items.push(("Costs", format!("{spread} / {comm} / {slip}")));
                }
            }
        }

        if let Some(split_str) = m.get("split").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            items.push(("Split", split_str.to_string()));
        } else if let Some(frac) = m
            .get("is_fraction")
            .or_else(|| m.get("train_fraction"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0 && *v < 1.0)
        {
            let is_pct = (frac * 100.0).round() as u32;
            let oos_pct = 100u32.saturating_sub(is_pct);
            items.push(("Split", format!("{is_pct}% IS / {oos_pct}% OOS")));
        }

        if let Some(cash) = m
            .get("initial_cash")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            items.push(("Initial Cash", format_initial_cash(cash)));
        }
    }

    if items.is_empty() {
        items.push(("Split", "70/30".to_string()));
        if let Some(stage) = results
            .iter()
            .find_map(|r| extract_filter_stage_label(r.params.as_ref()))
        {
            items.push(("Stage", stage));
        } else if let Some(kind) = results
            .iter()
            .map(|r| VerdictKind::from_raw(&r.verdict))
            .find(|k| *k != VerdictKind::Unknown)
        {
            items.push(("Mode", kind.label().to_string()));
        }
    }

    BacktestAssumptions {
        items,
        data_source,
        warning,
    }
}

/// Compact `Backtest Assumptions` strip rendered right above the report grid.
///
/// Omits raw `file://` source paths from the facts strip, while showing a subtle
/// amber warning banner whenever `warning` or synthetic `data_source` is present.
pub fn backtest_assumptions_strip(results: &[StrategyRunResult]) -> Div {
    let assumptions = extract_backtest_assumptions(results);
    let mut container = div().flex().flex_col().gap_1p5();

    let is_synthetic = assumptions
        .data_source
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("synthetic"));

    if let Some(warning) = assumptions.warning {
        let label = if is_synthetic {
            format!("Warning (synthetic): {warning}")
        } else {
            format!("Warning: {warning}")
        };
        container = container.child(
            div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(WARN_BG)
                .border_1()
                .border_color(WARN_FG)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(WARN_FG)
                .child(label),
        );
    } else if is_synthetic {
        container = container.child(
            div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(WARN_BG)
                .border_1()
                .border_color(WARN_FG)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(WARN_FG)
                .child("Warning: Synthetic data source used for this backtest."),
        );
    }

    let mut strip = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .whitespace_nowrap()
                .child("Backtest Assumptions"),
        );

    for (key, value) in assumptions.items {
        strip = strip.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .text_xs()
                .whitespace_nowrap()
                .child(div().text_color(MUTED).child(format!("{key}:")))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(value),
                ),
        );
    }

    container.child(strip)
}

/// Small labeled pill row summarizing a report card's exact parameters under its header.
pub fn param_chips_row(strategy_id: &str, params: Option<&Value>) -> Div {
    let pills = format_param_pills(strategy_id, params);
    pills.into_iter().fold(
        div().flex().flex_row().flex_wrap().items_center().gap_1(),
        |row, pill| {
            let (bg, border, value_color) = match pill.tone {
                ParamPillTone::Warning => (WARN_BG, BORDER, WARN_FG),
                ParamPillTone::Param => (ROW_ALT, BORDER, TEXT),
            };
            let mut chip = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_size(px(11.))
                .whitespace_nowrap();
            if let Some(key) = pill.key {
                chip = chip.child(
                    div()
                        .text_color(MUTED)
                        .font_weight(FontWeight::MEDIUM)
                        .child(key),
                );
            }
            chip = chip.child(
                div()
                    .text_color(value_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(pill.value),
            );
            row.child(chip)
        },
    )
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
        "xauusd_only" => "XAUUSD Only".to_string(),
        "gold_box" => "Gold Box".to_string(),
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
        "2. Select markets & Run Report",
        "Auto-sweep tests parameter combos and ranks profitable setups",
    ),
    (
        "3. Compare & open on chart",
        "Inspect IS + OOS equity curves, then click View on Chart",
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
            params: None,
            is_split_index: None,
            run_meta: None,
            data_source: None,
            warning: None,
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
        assert_eq!(OFFLINE_TITLE, "Quant Engine · Pro");
        assert_eq!(UNLOCK_PRO_LABEL, "Unlock Pro");
        let hint = offline_hint();
        assert!(hint.contains(URL_ENV_VAR));
        assert!(hint.contains(BIN_ENV_VAR));
        assert!(hint.contains("Manual Chart"));
        assert!(hint.contains("News Wire"));
        assert!(hint.contains("24h Dial"));
        assert!(hint.contains("ECO Calendar"));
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
        // No strategy auto-selected on launch; default ticker selected.
        assert!(state.selected_strategies.is_empty());
        assert!(!should_show_runner(&state));
        assert!(state.selected_tickers.contains("XAUUSD"));
        assert!(!state.can_run_report());

        // User selects first strategy -> runner opens up.
        state.toggle_strategy("ib_retest");
        assert!(state.selected_strategies.contains("ib_retest"));
        assert!(should_show_runner(&state));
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
    fn progressive_disclosure_launch_and_deselect() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        assert!(state.selected_strategies.is_empty());
        assert!(!should_show_runner(&state));

        let list = vec![
            sample_descriptor("volatility_breakout", "Volatility Breakout", "Breakout model"),
            sample_descriptor("ib_retest", "Initial Balance", "Bullish IB / Bearish IB"),
        ];
        state.apply_strategies_result(Ok(list));
        assert!(state.selected_strategies.is_empty());
        assert!(!should_show_runner(&state));

        // Selecting a strategy opens the runner.
        state.toggle_strategy("volatility_breakout");
        assert!(should_show_runner(&state));

        // Deselecting returns cleanly to the minimal launch view.
        state.toggle_strategy("volatility_breakout");
        assert!(state.selected_strategies.is_empty());
        assert!(!should_show_runner(&state));

        // With multiple selected, runner stays open until all are deselected.
        state.toggle_strategy("volatility_breakout");
        state.toggle_strategy("ib_retest");
        assert!(should_show_runner(&state));
        state.toggle_strategy("volatility_breakout");
        assert!(should_show_runner(&state));
        state.toggle_strategy("ib_retest");
        assert!(!should_show_runner(&state));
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
        assert_eq!(VerdictKind::from_raw("Screened"), VerdictKind::Screened);
        assert_eq!(VerdictKind::from_raw("screened"), VerdictKind::Screened);
        assert_eq!(VerdictKind::Screened.label(), "Screened");
        assert_ne!(VerdictKind::Screened.label(), "Unknown");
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

        // Defaults emitted flat at top level (including sweep: true by default).
        let req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("request");
        assert_eq!(req.params.get("filter_stage"), Some(&json!("unfiltered")));
        assert_eq!(req.params.get("base_price"), Some(&json!("session_open")));
        assert_eq!(req.params.get("offset_mode"), Some(&json!("atr")));
        assert_eq!(req.params.get("atr_window"), Some(&json!(5)));
        assert_eq!(req.params.get("k"), Some(&json!(0.25)));
        assert_eq!(req.params.get("direction"), Some(&json!("both")));
        assert_eq!(req.params.get("exit_mode"), Some(&json!("eod")));
        assert_eq!(req.params.get("weekend_exit"), Some(&json!(false)));
        assert_eq!(req.params.get("ib_mode"), Some(&json!("both")));
        assert_eq!(req.params.get("ib_bars"), Some(&json!(12)));
        assert_eq!(req.params.get("stop_r"), Some(&json!(0.25)));
        assert_eq!(req.params.get("sweep"), Some(&json!(true)));
        assert_eq!(req.params.get("is_fraction"), Some(&json!(0.7)));
        assert!(!req.params.contains_key("breakout"));
        assert!(!req.params.contains_key("ib"));
        assert!(!req.params.contains_key("parquet_paths"));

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

        let updated = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("updated request");
        assert_eq!(updated.params.get("filter_stage"), Some(&json!("filtered")));
        assert_eq!(updated.params.get("base_price"), Some(&json!("prev_close")));
        assert_eq!(updated.params.get("offset_mode"), Some(&json!("crabel")));
        assert_eq!(updated.params.get("atr_window"), Some(&json!(20)));
        assert_eq!(updated.params.get("k"), Some(&json!(0.75)));
        assert_eq!(updated.params.get("direction"), Some(&json!("long")));
        assert_eq!(updated.params.get("exit_mode"), Some(&json!("max_bars")));
        assert_eq!(updated.params.get("max_bars"), Some(&json!(8)));
        assert_eq!(updated.params.get("weekend_exit"), Some(&json!(true)));
        assert_eq!(updated.params.get("ib_mode"), Some(&json!("reversal")));
        assert_eq!(updated.params.get("ib_bars"), Some(&json!(18)));
        assert_eq!(updated.params.get("stop_r"), Some(&json!(0.5)));
        assert_eq!(updated.params.get("sweep"), Some(&json!(true)));
        assert_eq!(updated.params.get("is_fraction"), Some(&json!(0.7)));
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
        let ib_req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("ib request");
        assert!(!ib_req.params.contains_key("base_price"));
        assert_eq!(ib_req.params.get("ib_mode"), Some(&json!("breakout")));
        assert_eq!(ib_req.params.get("ib_bars"), Some(&json!(6)));
        assert_eq!(ib_req.params.get("stop_r"), Some(&json!(0.0)));
        assert_eq!(ib_req.params.get("sweep"), Some(&json!(true)));

        // Re-enable breakout and verify previous selections were preserved.
        state.toggle_strategy("breakout");
        let both_req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("both request");
        assert_eq!(
            both_req.params.get("filter_stage"),
            Some(&json!("filtered"))
        );
        assert_eq!(both_req.params.get("base_price"), Some(&json!("prev_high")));
        assert_eq!(both_req.params.get("offset_mode"), Some(&json!("sheldon")));
        assert_eq!(both_req.params.get("atr_window"), Some(&json!(40)));
        assert_eq!(both_req.params.get("k"), Some(&json!(1.0)));
        assert_eq!(both_req.params.get("direction"), Some(&json!("short")));
        assert_eq!(both_req.params.get("exit_mode"), Some(&json!("max_bars")));
        assert_eq!(both_req.params.get("max_bars"), Some(&json!(10)));
        assert_eq!(both_req.params.get("weekend_exit"), Some(&json!(true)));
        assert_eq!(both_req.params.get("ib_mode"), Some(&json!("breakout")));
        assert_eq!(both_req.params.get("ib_bars"), Some(&json!(6)));
        assert_eq!(both_req.params.get("stop_r"), Some(&json!(0.0)));
        assert_eq!(both_req.params.get("sweep"), Some(&json!(true)));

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

        let req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("request");
        assert!(!req.params.contains_key("exclude_dows"));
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

        let req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("request");
        assert_eq!(req.params.get("filter_stage"), Some(&json!("filtered")));
        assert_eq!(req.params.get("exclude_dows"), Some(&json!([3])));
        assert_eq!(req.params.get("sweep"), Some(&json!(true)));

        // Switching back to unfiltered omits exclude_dows while preserving toggle state.
        state.set_filter_stage(FilterStage::Unfiltered);
        let unfiltered_req = state
            .build_request_with_parquet_dir(Some(Path::new("/nonexistent/fortress_dir")))
            .expect("unfiltered req");
        assert_eq!(
            unfiltered_req.params.get("filter_stage"),
            Some(&json!("unfiltered"))
        );
        assert!(!unfiltered_req.params.contains_key("exclude_dows"));
        assert!(!state.breakout_params.is_dow_enabled(3));

        // Returning to filtered restores exclude_dows.
        state.set_filter_stage(FilterStage::Filtered);
        let refiltered = state.build_request().expect("refiltered req");
        assert_eq!(refiltered.params.get("exclude_dows"), Some(&json!([3])));

        // Preserved across strategy toggles.
        state.toggle_strategy("breakout");
        state.toggle_strategy("ib");
        assert!(!state
            .build_request()
            .expect("ib req")
            .params
            .contains_key("exclude_dows"));
        state.toggle_strategy("breakout");
        let restored = state.build_request().expect("restored req");
        assert_eq!(restored.params.get("exclude_dows"), Some(&json!([3])));

        // Re-enabling Thu removes exclude_dows again.
        state.toggle_breakout_dow(3);
        let clean = state.build_request().expect("clean req");
        assert!(!clean.params.contains_key("exclude_dows"));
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
            let p = state.build_request().unwrap().params;
            assert_eq!(p.get("filter_stage"), Some(&json!(expected)));
        }

        for (base, expected) in [
            (BasePrice::SessionOpen, "session_open"),
            (BasePrice::PrevClose, "prev_close"),
            (BasePrice::PrevHigh, "prev_high"),
            (BasePrice::PrevLow, "prev_low"),
        ] {
            state.set_base_price(base);
            let p = state.build_request().unwrap().params;
            assert_eq!(p.get("base_price"), Some(&json!(expected)));
        }

        for (mode, expected) in [
            (OffsetMode::Atr, "atr"),
            (OffsetMode::PrevRange, "prev_range"),
            (OffsetMode::Sheldon, "sheldon"),
            (OffsetMode::Crabel, "crabel"),
        ] {
            state.set_offset_mode(mode);
            let p = state.build_request().unwrap().params;
            assert_eq!(p.get("offset_mode"), Some(&json!(expected)));
        }

        for (dir, expected) in [
            (TradeDirection::Both, "both"),
            (TradeDirection::Long, "long"),
            (TradeDirection::Short, "short"),
        ] {
            state.set_direction(dir);
            let p = state.build_request().unwrap().params;
            assert_eq!(p.get("direction"), Some(&json!(expected)));
        }

        state.set_exit_mode(ExitMode::Eod);
        let eod = state.build_request().unwrap().params;
        assert_eq!(eod.get("exit_mode"), Some(&json!("eod")));
        assert!(!eod.contains_key("max_bars"));

        state.set_exit_mode(ExitMode::MaxBars);
        for &bars in MAX_BARS_OPTIONS {
            state.set_max_bars(bars);
            let mb = state.build_request().unwrap().params;
            assert_eq!(mb.get("exit_mode"), Some(&json!("max_bars")));
            assert_eq!(mb.get("max_bars"), Some(&json!(bars)));
        }

        state.toggle_weekend_exit();
        assert_eq!(
            state.build_request().unwrap().params.get("weekend_exit"),
            Some(&json!(true))
        );
        state.toggle_weekend_exit();
        assert_eq!(
            state.build_request().unwrap().params.get("weekend_exit"),
            Some(&json!(false))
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
        assert_eq!(EMPTY_STATE_STEPS[1].0, "2. Select markets & Run Report");
        assert!(EMPTY_STATE_STEPS[1].1.contains("Auto-sweep"));
        assert_eq!(EMPTY_STATE_STEPS[2].0, "3. Compare & open on chart");
        assert!(EMPTY_STATE_STEPS[2].1.contains("View on Chart"));
    }

    #[test]
    fn sorting_report_results_covers_every_option_and_nan_safety() {
        let mut r1 = sample_result("XAUUSD", "volatility_breakout", "Strong", false);
        r1.summary = json!({
            "total_net_pnl": 1000.0,
            "win_rate": 0.60,
            "np_dd_ratio_net": 2.0,
            "max_drawdown_net": 500.0,
            "trade_count": 30
        });
        r1.robustness = json!({ "core_metrics": { "k_ratio": 1.2, "sqn": 1.8 } });

        let mut r2 = sample_result("EURUSD", "volatility_breakout", "Strong", false);
        r2.summary = json!({
            "total_net_pnl": 2500.0,
            "win_rate": 0.45,
            "np_dd_ratio_net": 5.0,
            "max_drawdown_net": 200.0,
            "trade_count": 15
        });
        r2.robustness = json!({ "core_metrics": { "k_ratio": 2.5, "sqn": 1.1 } });

        let mut r3 = sample_result("US500", "ib_breakout", "Weak", false);
        r3.summary = json!({
            "total_net_pnl": -300.0,
            "win_rate": 0.72,
            "np_dd_ratio_net": f64::NAN,
            "max_drawdown_net": 900.0,
            "trade_count": 60
        });
        r3.robustness = json!({ "core_metrics": { "k_ratio": -0.4, "sqn": 2.9 } });

        let mut r4 = sample_result("NAS100", "ib_breakout", "Unknown", false);
        r4.summary = json!({});
        r4.robustness = json!({});

        let results = vec![r1, r2, r3, r4];
        let tickers_for = |sort| -> Vec<&str> {
            sort_report_results(&results, sort)
                .into_iter()
                .map(|(_, r)| r.ticker.as_str())
                .collect()
        };

        // NP/DD desc: EURUSD (5.0), XAUUSD (2.0), then NaN/missing (US500, NAS100) preserving order
        assert_eq!(
            tickers_for(ReportSort::NpDd),
            vec!["EURUSD", "XAUUSD", "US500", "NAS100"]
        );
        // Net PnL desc
        assert_eq!(
            tickers_for(ReportSort::NetPnl),
            vec!["EURUSD", "XAUUSD", "US500", "NAS100"]
        );
        // Win Rate desc
        assert_eq!(
            tickers_for(ReportSort::WinRate),
            vec!["US500", "XAUUSD", "EURUSD", "NAS100"]
        );
        // K-Ratio desc
        assert_eq!(
            tickers_for(ReportSort::KRatio),
            vec!["EURUSD", "XAUUSD", "US500", "NAS100"]
        );
        // SQN desc
        assert_eq!(
            tickers_for(ReportSort::Sqn),
            vec!["US500", "XAUUSD", "EURUSD", "NAS100"]
        );
        // Max DD asc (lowest first), missing last
        assert_eq!(
            tickers_for(ReportSort::MaxDd),
            vec!["EURUSD", "XAUUSD", "US500", "NAS100"]
        );
        // Trades desc
        assert_eq!(
            tickers_for(ReportSort::Trades),
            vec!["US500", "XAUUSD", "EURUSD", "NAS100"]
        );
    }

    #[test]
    fn param_chips_format_breakout_modes_ib_and_fallback() {
        let vb_atr = json!({
            "filter_stage": "unfiltered",
            "base_price": "session_open",
            "offset_mode": "atr",
            "atr_window": 5,
            "k": 0.25,
            "direction": "both",
            "exit_mode": "eod"
        });
        assert_eq!(
            format_param_chips("volatility_breakout", Some(&vb_atr)),
            vec!["Session Open · ATR(5) · k=0.25 · Both · EOD", "Unfiltered"]
        );

        let vb_prev_range = json!({
            "filter_stage": "filtered",
            "base_price": "prev_high",
            "offset_mode": "prev_range",
            "k": 0.75,
            "direction": "short",
            "exit_mode": "eod",
            "exclude_dows": [1, 3]
        });
        assert_eq!(
            format_param_chips("vb_custom", Some(&vb_prev_range)),
            vec![
                "Prev High · Prev Range · k=0.75 · Short · EOD",
                "Filtered",
                "Excl: Tue, Thu"
            ]
        );

        let vb_sheldon = json!({
            "filter_stage": "unfiltered",
            "base_price": "prev_close",
            "offset_mode": "sheldon",
            "k": 0.5,
            "direction": "long",
            "exit_mode": "max_bars",
            "max_bars": 8
        });
        assert_eq!(
            format_param_chips("volatility_breakout", Some(&vb_sheldon)),
            vec!["Prev Close · Sheldon · k=0.50 · Long · Max 8b", "Unfiltered"]
        );

        let vb_crabel = json!({
            "base_price": "prev_low",
            "offset_mode": "crabel",
            "k": 1.0,
            "direction": "both",
            "exit_mode": "max_bars",
            "max_bars": 5,
            "weekend_exit": true
        });
        assert_eq!(
            format_param_chips("volatility_breakout", Some(&vb_crabel)),
            vec!["Prev Low · Crabel · k=1.00 · Both · Max 5b · Wknd Exit"]
        );

        let ib_both = json!({
            "ib_mode": "both",
            "ib_bars": 12,
            "stop_r": 0.25
        });
        assert_eq!(
            format_param_chips("ib_breakout", Some(&ib_both)),
            vec!["IB Both · 12 bars · Stop 0.25R"]
        );

        // Fallback when params is None
        assert_eq!(
            format_param_chips("volatility_breakout", None),
            vec!["Volatility Breakout"]
        );
        assert_eq!(
            format_param_chips("ib_retest", None),
            vec!["Initial Balance"]
        );
    }

    #[test]
    fn is_oos_slicing_and_split_fraction_clamp_safely() {
        // Empty
        assert_eq!(compute_is_split_index(0, None), 0);
        assert_eq!(slice_is_equity(&[], None), &[] as &[f64]);
        assert_eq!(compute_split_fraction(0, None), None);
        assert_eq!(compute_split_fraction(0, Some(5)), None);

        // 1-point
        assert_eq!(compute_is_split_index(1, None), 0);
        assert_eq!(compute_is_split_index(1, Some(1)), 1);
        assert_eq!(compute_split_fraction(1, None), None);
        assert_eq!(compute_split_fraction(1, Some(0)), None);

        // Normal 10-point curve: default 70/30 -> index 7
        let eq: Vec<f64> = (0..10).map(|i| 100.0 + i as f64).collect();
        assert_eq!(compute_is_split_index(10, None), 7);
        assert_eq!(slice_is_equity(&eq, None).len(), 7);
        let frac = compute_split_fraction(10, None).expect("split frac");
        assert!((frac - (7.0 / 9.0)).abs() < 1e-6);

        // Explicit valid split index
        assert_eq!(slice_is_equity(&eq, Some(4)).len(), 4);
        let exp_frac = compute_split_fraction(10, Some(4)).expect("explicit frac");
        assert!((exp_frac - (4.0 / 9.0)).abs() < 1e-6);

        // Out-of-bounds explicit split index clamps safely
        assert_eq!(compute_is_split_index(10, Some(999)), 10);
        assert_eq!(slice_is_equity(&eq, Some(999)).len(), 10);
        assert_eq!(compute_split_fraction(10, Some(999)), Some(1.0));
        assert_eq!(compute_split_fraction(10, Some(0)), Some(0.0));
    }

    #[test]
    fn auto_sweep_defaults_are_enabled_and_manual_params_collapsed() {
        let state = StrategiesHomeState::new(true, Some("XAUUSD"));
        assert_eq!(state.run_mode, RunMode::GridSweep);
        assert!(!state.show_manual_params);
        assert!(state.profitable_only);
        assert_eq!(state.equity_view, EquityView::IsPlusOos);
        assert_eq!(state.sort_by, ReportSort::NpDd);
        assert!(!state.sort_by.is_ascending());
    }

    #[test]
    fn profitable_only_filter_hides_non_positive_and_counts_accurately() {
        let mut r_pos_hi = sample_result("XAUUSD", "volatility_breakout", "Strong", false);
        r_pos_hi.summary = json!({ "total_net_pnl": 1200.0, "np_dd_ratio_net": 3.5 });

        let mut r_zero = sample_result("EURUSD", "volatility_breakout", "Weak", false);
        r_zero.summary = json!({ "total_net_pnl": 0.0, "np_dd_ratio_net": 0.0 });

        let mut r_neg = sample_result("US500", "ib_breakout", "Weak", false);
        r_neg.summary = json!({ "total_net_pnl": -450.0, "np_dd_ratio_net": -1.2 });

        let mut r_pos_lo = sample_result("NAS100", "ib_breakout", "Acceptable", false);
        r_pos_lo.summary = json!({ "net_pnl": 150.25, "np_dd_ratio_net": 1.1 });

        let mut r_missing = sample_result("GBPUSD", "ib_breakout", "Unknown", false);
        r_missing.summary = json!({});

        let results = vec![r_pos_hi, r_zero, r_neg.clone(), r_pos_lo, r_missing];

        // Profitable Only keeps strictly > 0.0 PnL and preserves NP/DD desc order.
        let filtered = filter_and_sort_reports(&results, ReportSort::NpDd, true);
        assert_eq!(filtered.shown, 2);
        assert_eq!(filtered.total, 5);
        assert_eq!(
            filtered
                .items
                .iter()
                .map(|(idx, r)| (*idx, r.ticker.as_str()))
                .collect::<Vec<_>>(),
            vec![(0, "XAUUSD"), (3, "NAS100")]
        );
        assert_eq!(
            format_report_count_label(filtered.shown, filtered.total, true),
            "Showing 2 profitable of 5 tested"
        );

        // Show All brings every card back.
        let all = filter_and_sort_reports(&results, ReportSort::NpDd, false);
        assert_eq!(all.shown, 5);
        assert_eq!(all.total, 5);
        assert_eq!(
            format_report_count_label(all.shown, all.total, false),
            "Showing all 5 tested"
        );

        // When every combo lost money, profitable_only yields 0 shown with explicit guidance.
        let losing_only = vec![r_neg];
        let empty = filter_and_sort_reports(&losing_only, ReportSort::NpDd, true);
        assert_eq!(empty.shown, 0);
        assert_eq!(empty.total, 1);
        assert_eq!(
            empty_profitable_message(empty.total),
            "No profitable strategies in this sweep — click Show All to inspect all 1 tested combinations."
        );
    }

    #[test]
    fn grid_sweep_toggle_emits_sweep_true_in_engine_request() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("breakout");

        // Grid Sweep mode (default) emits top-level sweep: true for Volatility Breakout.
        assert_eq!(state.run_mode, RunMode::GridSweep);
        let vb_sweep_req = state.build_request().expect("vb sweep req");
        assert_eq!(vb_sweep_req.params.get("sweep"), Some(&json!(true)));
        assert!(!vb_sweep_req.params.contains_key("breakout"));

        // Also emits top-level sweep: true for Initial Balance.
        state.focus_strategy("ib");
        let ib_sweep_req = state.build_request().expect("ib sweep req");
        assert_eq!(ib_sweep_req.params.get("sweep"), Some(&json!(true)));
        assert!(!ib_sweep_req.params.contains_key("ib"));

        // Single mode omits sweep.
        state.set_run_mode(RunMode::Single);
        let single_req = state.build_request().expect("single req");
        assert!(!single_req.params.contains_key("sweep"));
    }

    #[test]
    fn build_request_resolves_fortress_parquet_paths_when_present() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "bajang_fortress_paths_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create temp fortress dir");

        let xau_file = tmp_dir.join("xauusd_m5.parquet");
        let us500_file = tmp_dir.join("usa500idxusd_m5.parquet");
        std::fs::write(&xau_file, b"").expect("write dummy xau parquet");
        std::fs::write(&us500_file, b"").expect("write dummy us500 parquet");

        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("breakout");
        state.toggle_ticker("US500");

        let req = state
            .build_request_with_parquet_dir(Some(&tmp_dir))
            .expect("request with parquet dir");
        assert_eq!(req.params.get("sweep"), Some(&json!(true)));
        assert_eq!(
            req.params.get("parquet_paths"),
            Some(&json!({
                "US500": us500_file.to_string_lossy(),
                "XAUUSD": xau_file.to_string_lossy(),
            }))
        );

        // Cleanly omits parquet_paths when no local file exists.
        let empty_dir = tmp_dir.join("missing");
        let missing_req = state
            .build_request_with_parquet_dir(Some(&empty_dir))
            .expect("request with missing dir");
        assert!(!missing_req.params.contains_key("parquet_paths"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn multi_card_results_render_and_count_properly() {
        let mut results = Vec::new();
        for (i, pnl) in [1200.0, -350.0, 480.0, 0.0].into_iter().enumerate() {
            let mut r = sample_result("US500", "breakout", "Pass", false);
            r.summary = json!({
                "total_net_pnl": pnl,
                "np_dd_ratio_net": pnl / 100.0,
                "trade_count": 20 + i,
            });
            results.push(r);
        }

        let show_all = filter_and_sort_reports(&results, ReportSort::NpDd, false);
        assert_eq!(show_all.total, 4);
        assert_eq!(show_all.shown, 4);
        assert_eq!(show_all.items.len(), 4);
        assert_eq!(
            format_report_count_label(show_all.shown, show_all.total, false),
            "Showing all 4 tested"
        );

        let profitable = filter_and_sort_reports(&results, ReportSort::NpDd, true);
        assert_eq!(profitable.total, 4);
        assert_eq!(profitable.shown, 2);
        assert_eq!(profitable.items.len(), 2);
        assert_eq!(
            format_report_count_label(profitable.shown, profitable.total, true),
            "Showing 2 profitable of 4 tested"
        );
    }

    #[test]
    fn single_strategy_focus_view_and_back_to_strategies() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.apply_strategies_result(Ok(vec![
            sample_descriptor("volatility_breakout", "Volatility Breakout", "Breakout model"),
            sample_descriptor("ib_retest", "Initial Balance", "Bullish IB / Bearish IB"),
        ]));

        // Launch state: pure 2-card launch, everything else hidden.
        assert_eq!(state.active_strategy(), None);
        assert!(!should_show_runner(&state));
        assert!(!show_vb_workspace(&state));
        assert!(!show_ib_workspace(&state));
        assert!(!show_fortress_terminal(&state));
        assert_eq!(active_strategy_title(&state), "Strategies");

        // Focusing breakout: VB workspace only, Fortress M5 Terminal hidden.
        state.focus_strategy("volatility_breakout");
        state.set_base_price(BasePrice::PrevClose);
        state.toggle_manual_params();
        state.apply_run_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![sample_result("XAUUSD", "volatility_breakout", "Strong", false)],
        }));
        assert_eq!(state.active_strategy(), Some("volatility_breakout"));
        assert!(should_show_runner(&state));
        assert!(show_vb_workspace(&state));
        assert!(!show_ib_workspace(&state));
        assert!(!show_fortress_terminal(&state));
        assert_eq!(active_strategy_title(&state), "Volatility Breakout");

        // Focusing IB: replaces VB, shows IB workspace + Fortress M5 Terminal, clears stale results.
        state.focus_strategy("ib_retest");
        assert_eq!(state.active_strategy(), Some("ib_retest"));
        assert_eq!(state.selected_strategies.len(), 1);
        assert!(should_show_runner(&state));
        assert!(!show_vb_workspace(&state));
        assert!(show_ib_workspace(&state));
        assert!(show_fortress_terminal(&state));
        assert!(!state.show_manual_params);
        assert_eq!(state.run_state, RunState::Idle);
        assert_eq!(active_strategy_title(&state), "Initial Balance");
        // Saved VB preset preserved across focus switch.
        assert_eq!(state.breakout_params.base_price, BasePrice::PrevClose);

        // Clicking Back to Strategies returns cleanly to pure 2-card launch state.
        state.toggle_manual_params();
        state.back_to_strategies();
        assert_eq!(state.active_strategy(), None);
        assert!(state.selected_strategies.is_empty());
        assert!(!state.show_manual_params);
        assert!(!should_show_runner(&state));
        assert!(!show_vb_workspace(&state));
        assert!(!show_ib_workspace(&state));
        assert!(!show_fortress_terminal(&state));
    }

    #[test]
    fn screened_verdict_maps_cleanly_without_unknown() {
        for raw in ["Screened", "screened", "  SCREENED  ", "screen"] {
            let kind = VerdictKind::from_raw(raw);
            assert_eq!(kind, VerdictKind::Screened);
            assert_eq!(kind.label(), "Screened");
            assert_ne!(kind.label(), "Unknown");
            let (fg, bg) = kind.colors();
            assert_eq!((fg, bg), (SCREENED_FG, SCREENED_BG));
        }
    }

    #[test]
    fn param_pills_format_volatility_breakout_and_initial_balance() {
        let vb = json!({
            "base_price": "session_open",
            "offset_mode": "atr",
            "atr_window": 5,
            "k": 0.75,
            "direction": "both",
            "exit_mode": "eod",
            "weekend_exit": true,
            "filter_stage": "unfiltered"
        });
        assert_eq!(
            format_param_pills("volatility_breakout", Some(&vb)),
            vec![
                ParamPill::labeled("Base:", "Session Open"),
                ParamPill::labeled("Offset:", "ATR(5)"),
                ParamPill::labeled("k:", "0.75"),
                ParamPill::labeled("Dir:", "Both"),
                ParamPill::labeled("Exit:", "EOD"),
                ParamPill::plain("Weekend Exit"),
            ]
        );
        assert_eq!(
            extract_filter_stage_label(Some(&vb)).as_deref(),
            Some("Unfiltered")
        );

        let vb_max_bars = json!({
            "base_price": "prev_close",
            "offset_mode": "prev_range",
            "k": 0.5,
            "direction": "long",
            "exit_mode": "max_bars",
            "max_bars": 24,
            "filter_stage": "filtered"
        });
        assert_eq!(
            format_param_pills("volatility_breakout", Some(&vb_max_bars)),
            vec![
                ParamPill::labeled("Base:", "Prev Close"),
                ParamPill::labeled("Offset:", "Prev Range"),
                ParamPill::labeled("k:", "0.50"),
                ParamPill::labeled("Dir:", "Long"),
                ParamPill::labeled("Exit:", "Max 24 bars"),
            ]
        );
        assert_eq!(
            extract_filter_stage_label(Some(&vb_max_bars)).as_deref(),
            Some("Filtered")
        );

        let ib = json!({
            "ib_mode": "both",
            "ib_bars": 12,
            "stop_r": 1.0,
            "filter_stage": "unfiltered"
        });
        assert_eq!(
            format_param_pills("ib_breakout", Some(&ib)),
            vec![
                ParamPill::labeled("Mode:", "Both"),
                ParamPill::labeled("IB:", "12 bars"),
                ParamPill::labeled("Stop:", "1.00R"),
            ]
        );
        assert_eq!(
            format_param_pills("volatility_breakout", None),
            vec![ParamPill::plain("Volatility Breakout")]
        );
    }

    #[test]
    fn param_pills_use_strategy_id_on_mixed_maps_and_ignore_unknown_stages() {
        let mixed = json!({
            "base_price": "session_open",
            "offset_mode": "prev_range",
            "k": 0.75,
            "direction": "both",
            "exit_mode": "eod",
            "ib_mode": "both",
            "ib_bars": 12,
            "stop_r": 1.0,
            "filter_stage": "experimental_stage"
        });

        // IB strategy_id must only emit IB pills even when breakout keys are present.
        assert_eq!(
            format_param_pills("ib_breakout", Some(&mixed)),
            vec![
                ParamPill::labeled("Mode:", "Both"),
                ParamPill::labeled("IB:", "12 bars"),
                ParamPill::labeled("Stop:", "1.00R"),
            ]
        );

        // VB strategy_id must only emit VB pills even when IB keys are present.
        assert_eq!(
            format_param_pills("volatility_breakout", Some(&mixed)),
            vec![
                ParamPill::labeled("Base:", "Session Open"),
                ParamPill::labeled("Offset:", "Prev Range"),
                ParamPill::labeled("k:", "0.75"),
                ParamPill::labeled("Dir:", "Both"),
                ParamPill::labeled("Exit:", "EOD"),
            ]
        );

        // Unknown strategy_id with mixed keys falls back to clean strategy label.
        assert_eq!(
            format_param_pills("custom_strategy", Some(&mixed)),
            vec![ParamPill::plain("Custom Strategy")]
        );

        // Unknown or empty filter_stage values are omitted rather than echoed.
        assert_eq!(extract_filter_stage_label(Some(&mixed)), None);
        assert!(filter_stage_badge(Some(&mixed)).is_none());
        assert_eq!(
            extract_filter_stage_label(Some(&json!({ "filter_stage": "" }))),
            None
        );
        assert_eq!(
            extract_filter_stage_label(Some(&json!({ "filter_stage": "Filtered" }))),
            Some("Filtered".to_string())
        );
    }

    #[test]
    fn backtest_assumptions_handles_present_omitted_and_warning() {
        let mut with_meta = sample_result("US500", "volatility_breakout", "Screened", false);
        with_meta.run_meta = Some(json!({
            "bars": 1001089,
            "period": "2016–2026",
            "session": "utc_daily",
            "costs": { "spread": 0.4, "commission_per_side": 0.0, "slippage": 0.1 },
            "is_fraction": 0.7,
            "initial_cash": 100000.0
        }));
        with_meta.data_source = Some("synthetic".to_string());
        with_meta.warning = Some("Using synthetic bars for US500".to_string());

        let parsed = extract_backtest_assumptions(&[with_meta]);
        assert_eq!(parsed.data_source.as_deref(), Some("synthetic"));
        assert_eq!(
            parsed.warning.as_deref(),
            Some("Using synthetic bars for US500")
        );
        assert_eq!(
            parsed.items,
            vec![
                ("Bars", "1,001,089".to_string()),
                ("Period", "2016–2026".to_string()),
                ("Session", "utc_daily".to_string()),
                ("Costs", "0.4 / 0 / 0.1".to_string()),
                ("Split", "70% IS / 30% OOS".to_string()),
                ("Initial Cash", "$100k".to_string()),
            ]
        );

        let mut without_meta = sample_result("US500", "volatility_breakout", "Screened", false);
        without_meta.params = Some(json!({ "filter_stage": "unfiltered" }));
        let fallback = extract_backtest_assumptions(&[without_meta]);
        assert!(fallback.warning.is_none());
        assert!(fallback.data_source.is_none());
        assert_eq!(
            fallback.items,
            vec![
                ("Split", "70/30".to_string()),
                ("Stage", "Unfiltered".to_string()),
            ]
        );
    }

    #[test]
    fn run_button_label_matches_active_strategy() {
        let mut state = StrategiesHomeState::new(true, Some("US500"));
        assert_eq!(run_button_label(&state, false), "Run Report");
        assert_eq!(run_button_label(&state, true), "Running…");

        state.focus_strategy("volatility_breakout");
        assert_eq!(run_button_label(&state, false), "Run Backtest");
        assert_eq!(run_button_label(&state, true), "Running…");

        state.focus_strategy("ib_breakout");
        assert_eq!(run_button_label(&state, false), "Run Report");
        assert_eq!(run_button_label(&state, true), "Running…");
    }

    #[test]
    fn is_only_crops_and_rescales_while_is_plus_oos_spans_full_curve() {
        // IS portion climbs 100 -> 110 -> 120; OOS jumps sharply to 200.
        let equity = vec![100.0, 110.0, 120.0, 115.0, 200.0];
        let is_slice = slice_is_equity(&equity, Some(3));
        assert_eq!(is_slice, &[100.0, 110.0, 120.0]);

        let is_curve = normalize_equity_points(is_slice).expect("IS curve");
        assert_eq!(is_curve.points.len(), 3);
        // Horizontal and vertical ranges fill the entire [0.0, 1.0] box.
        assert!((is_curve.points[0].0 - 0.0).abs() < 1e-6);
        assert!((is_curve.points[2].0 - 1.0).abs() < 1e-6);
        assert!((is_curve.points[0].1 - 0.0).abs() < 1e-6);
        assert!((is_curve.points[2].1 - 1.0).abs() < 1e-6);

        let full_curve = normalize_equity_points(&equity).expect("full curve");
        assert_eq!(full_curve.points.len(), 5);
        assert!((full_curve.points[0].0 - 0.0).abs() < 1e-6);
        assert!((full_curve.points[4].0 - 1.0).abs() < 1e-6);
        // Index 2 (120.0) is only 0.2 on full scale vs 1.0 on cropped IS scale.
        assert!((full_curve.points[2].1 - 0.2).abs() < 1e-6);

        // IS badge label uses run_meta.is_fraction when present, defaults to 70%.
        assert_eq!(format_is_badge_label(None), "IS (70%)");
        assert_eq!(
            format_is_badge_label(Some(&json!({ "is_fraction": 0.65 }))),
            "IS (65%)"
        );
        assert_eq!(
            format_is_badge_label(Some(&json!({ "is_fraction": 1.5 }))),
            "IS (70%)"
        );
    }

    #[test]
    fn new_equity_high_indices_handles_peaks_and_edge_cases() {
        assert_eq!(new_equity_high_indices(&[]), Vec::<usize>::new());
        assert_eq!(new_equity_high_indices(&[100.0]), Vec::<usize>::new());
        assert_eq!(
            new_equity_high_indices(&[100.0, 100.0, 100.0]),
            Vec::<usize>::new()
        );
        assert_eq!(
            new_equity_high_indices(&[100.0, 90.0, 80.0, 85.0]),
            Vec::<usize>::new()
        );
        // Negative-only rising curve still tracks strictly increasing peaks.
        assert_eq!(
            new_equity_high_indices(&[-500.0, -300.0, -400.0, -100.0, -100.0, -50.0]),
            vec![1, 3, 5]
        );
        // Non-finite values are skipped cleanly so indices match finite points.
        assert_eq!(
            new_equity_high_indices(&[100.0, f64::NAN, 120.0, 110.0, f64::INFINITY, 150.0]),
            vec![1, 3]
        );
    }

    #[test]
    fn downsample_for_sparkline_caps_million_point_curve_and_preserves_extrema() {
        let n = 1_000_000_usize;
        let mut values: Vec<f64> = (0..n).map(|i| 100_000.0 + (i as f64) * 0.01).collect();
        let global_min = 95_123.45;
        let global_max = 125_678.90;
        values[234_567] = global_min;
        values[765_432] = global_max;
        let start = values[0];
        let end = values[n - 1];
        let split_idx = 700_000_usize;

        let started = std::time::Instant::now();
        let ds = downsample_for_sparkline(&values, MAX_SPARKLINE_POINTS, Some(split_idx));
        let elapsed = started.elapsed();

        assert!(
            ds.values.len() <= MAX_SPARKLINE_POINTS,
            "expected <= {}, got {}",
            MAX_SPARKLINE_POINTS,
            ds.values.len()
        );
        assert_eq!(ds.values.first().copied(), Some(start));
        assert_eq!(ds.values.last().copied(), Some(end));
        assert!(
            ds.values.contains(&global_min),
            "global min {global_min} must be preserved"
        );
        assert!(
            ds.values.contains(&global_max),
            "global max {global_max} must be preserved"
        );

        let mapped_split = ds.mapped_split_index.expect("mapped split index");
        assert!(mapped_split > 0 && mapped_split < ds.values.len());
        let frac = compute_split_fraction(ds.values.len(), Some(mapped_split))
            .expect("split fraction");
        assert!(
            (frac - 0.7).abs() < 0.02,
            "expected mapped split fraction near 0.70, got {frac}"
        );
        assert!(
            elapsed.as_secs() < 2,
            "downsampling 1M points took too long: {elapsed:?}"
        );
    }

    #[test]
    fn downsample_for_sparkline_is_only_crop_stays_bounded() {
        let n = 1_000_000_usize;
        let values: Vec<f64> = (0..n).map(|i| 100_000.0 + (i as f64) * 0.01).collect();
        let is_slice = slice_is_equity(&values, Some(650_000));
        let ds = downsample_for_sparkline(is_slice, MAX_SPARKLINE_POINTS, None);

        assert!(ds.values.len() <= MAX_SPARKLINE_POINTS);
        assert_eq!(ds.values.first().copied(), Some(values[0]));
        assert_eq!(ds.values.last().copied(), Some(values[649_999]));
        assert_eq!(ds.mapped_split_index, None);
        assert!(normalize_equity_points(&ds.values).is_some());
    }

    #[test]
    fn cost_mode_serializes_exact_cost_params_in_engine_request() {
        assert_eq!(
            serde_json::to_value(CostMode::Gross0Pt.to_cost_params()).expect("gross json"),
            json!({
                "spread": 0.0,
                "commission_per_side": 0.0,
                "slippage": 0.0
            })
        );
        assert_eq!(
            serde_json::to_value(CostMode::Cfd1Pt.to_cost_params()).expect("cfd json"),
            json!({
                "spread": 0.5,
                "commission_per_side": 0.0,
                "slippage": 0.25
            })
        );

        let mut state = StrategiesHomeState::new(true, Some("US500"));
        state.focus_strategy("volatility_breakout");
        assert_eq!(state.cost_mode, CostMode::Gross0Pt);
        let gross_req = state.build_request().expect("gross req");
        assert_eq!(gross_req.costs.spread, 0.0);
        assert_eq!(gross_req.costs.slippage, 0.0);
        assert_eq!(gross_req.costs.commission_per_side, 0.0);

        state.set_cost_mode(CostMode::Cfd1Pt);
        let cfd_req = state.build_request().expect("cfd req");
        assert_eq!(cfd_req.costs.spread, 0.5);
        assert_eq!(cfd_req.costs.slippage, 0.25);
        assert_eq!(cfd_req.costs.commission_per_side, 0.0);
    }

    #[test]
    fn dropdown_toggle_and_selection_state_transitions() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("volatility_breakout");
        assert!(!state.ticker_dropdown_open);
        assert!(!state.sort_dropdown_open);
        assert_eq!(state.active_ticker(), Some("XAUUSD"));

        // Opening ticker dropdown closes sort dropdown.
        state.toggle_ticker_dropdown();
        assert!(state.ticker_dropdown_open);
        assert!(!state.sort_dropdown_open);

        state.toggle_sort_dropdown();
        assert!(!state.ticker_dropdown_open);
        assert!(state.sort_dropdown_open);

        // Selecting a sort updates sort_by and closes menu.
        state.select_sort(ReportSort::KRatio);
        assert_eq!(state.sort_by, ReportSort::KRatio);
        assert!(!state.sort_dropdown_open);

        // Selecting a ticker replaces selection with single ticker and closes menu.
        state.toggle_ticker_dropdown();
        state.select_single_ticker("US500");
        assert!(!state.ticker_dropdown_open);
        assert_eq!(state.active_ticker(), Some("US500"));
        assert_eq!(state.selected_tickers.len(), 1);

        // Opening Params closes any open dropdown.
        state.toggle_ticker_dropdown();
        assert!(state.ticker_dropdown_open);
        state.toggle_manual_params();
        assert!(!state.ticker_dropdown_open);
        assert!(!state.sort_dropdown_open);
    }

    #[test]
    fn compact_count_label_formats_cleanly() {
        assert_eq!(
            format_compact_count_label(12, 16, true),
            "12 of 16 profitable"
        );
        assert_eq!(format_compact_count_label(16, 16, false), "16 tested");
    }

    #[test]
    fn assumptions_strip_omits_raw_file_source_and_zero_costs_while_preserving_synthetic_warning() {
        let mut file_res = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        file_res.data_source = Some(
            "file:/home/siseng/Documents/07_TradingStuff/Backtesting/data/BreakoutOS/fortress_parquet_m5/xauusd_m5.parquet".to_string(),
        );
        file_res.run_meta = Some(json!({
            "bars": 500000,
            "period": "2020–2026",
            "session": "utc_daily",
            "costs": { "spread": 0.0, "commission_per_side": 0.0, "slippage": 0.0 },
            "is_fraction": 0.7,
            "initial_cash": 100000.0
        }));

        let parsed = extract_backtest_assumptions(&[file_res.clone()]);
        // Raw file path is NOT included in the compact facts items.
        assert!(parsed
            .items
            .iter()
            .all(|(k, v)| *k != "Source" && !v.contains("file:")));
        // Zero costs are omitted.
        assert!(parsed.items.iter().all(|(k, _)| *k != "Costs"));
        // Calling the strip renderer must succeed without warning on real file data.
        let _strip = backtest_assumptions_strip(&[file_res]);

        // Synthetic data_source still triggers warning metadata even when warning is absent.
        let mut synth = sample_result("US500", "volatility_breakout", "Screened", false);
        synth.data_source = Some("synthetic".to_string());
        synth.warning = None;
        let synth_parsed = extract_backtest_assumptions(&[synth.clone()]);
        assert_eq!(synth_parsed.data_source.as_deref(), Some("synthetic"));
        let _synth_strip = backtest_assumptions_strip(&[synth]);

        // Non-zero costs are still displayed.
        let mut cfd = sample_result("US500", "volatility_breakout", "Screened", false);
        cfd.run_meta = Some(json!({
            "bars": 1000,
            "costs": { "spread": 0.5, "commission_per_side": 0.0, "slippage": 0.25 }
        }));
        let cfd_parsed = extract_backtest_assumptions(&[cfd]);
        assert!(cfd_parsed
            .items
            .contains(&("Costs", "0.5 / 0 / 0.25".to_string())));
    }

    #[test]
    fn build_filtered_request_locks_params_and_emits_only_active_filters() {
        let mut baseline = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        baseline.params = Some(json!({
            "filter_stage": "unfiltered",
            "base_price": "prev_close",
            "offset_mode": "prev_range",
            "k": 0.5,
            "atr_window": 14,
            "direction": "long",
            "exit_mode": "max_bars",
            "max_bars": 8,
            "weekend_exit": true,
            "is_fraction": 0.7
        }));

        // Default FilterLabState: all 5 days on, ADX Off, Gross 0pt.
        let mut lab = FilterLabState::new(baseline, CostMode::Gross0Pt);
        let default_req = build_filtered_request(&lab, Some(Path::new("/nonexistent/dir")));
        assert_eq!(default_req.tickers, vec!["XAUUSD"]);
        assert_eq!(default_req.strategy_ids, vec!["volatility_breakout"]);
        assert_eq!(default_req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(
            default_req.params.get("filter_stage"),
            Some(&json!("filtered"))
        );
        assert_eq!(
            default_req.params.get("base_price"),
            Some(&json!("prev_close"))
        );
        assert_eq!(
            default_req.params.get("offset_mode"),
            Some(&json!("prev_range"))
        );
        assert_eq!(default_req.params.get("k"), Some(&json!(0.5)));
        assert_eq!(default_req.params.get("atr_window"), Some(&json!(14)));
        assert_eq!(default_req.params.get("direction"), Some(&json!("long")));
        assert_eq!(default_req.params.get("exit_mode"), Some(&json!("max_bars")));
        assert_eq!(default_req.params.get("max_bars"), Some(&json!(8)));
        assert_eq!(default_req.params.get("weekend_exit"), Some(&json!(true)));
        assert!(!default_req.params.contains_key("exclude_dows"));
        assert!(!default_req.params.contains_key("adx_sma_mode"));
        assert!(!default_req.params.contains_key("adx_sma_period"));
        assert_eq!(default_req.costs, CostMode::Gross0Pt.to_cost_params());

        // Enable Mon/Thu exclusion, ADX Rising (above) period 20, and CFD 1pt costs.
        lab.toggle_dow(0); // Mon
        lab.toggle_dow(3); // Thu
        lab.set_adx_sma_mode(AdxSmaFilterMode::Above);
        lab.set_adx_sma_period(20);
        lab.set_cost_mode(CostMode::Cfd1Pt);

        let active_req = build_filtered_request(&lab, Some(Path::new("/nonexistent/dir")));
        assert_eq!(active_req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(
            active_req.params.get("exclude_dows"),
            Some(&json!([0, 3]))
        );
        assert_eq!(
            active_req.params.get("adx_sma_mode"),
            Some(&json!("above"))
        );
        assert_eq!(active_req.params.get("adx_sma_period"), Some(&json!(20)));
        assert_eq!(active_req.costs, CostMode::Cfd1Pt.to_cost_params());

        // Switch to ADX Falling (below) period 10.
        lab.set_adx_sma_mode(AdxSmaFilterMode::Below);
        lab.set_adx_sma_period(10);
        let falling_req = build_filtered_request(&lab, Some(Path::new("/nonexistent/dir")));
        assert_eq!(
            falling_req.params.get("adx_sma_mode"),
            Some(&json!("below"))
        );
        assert_eq!(falling_req.params.get("adx_sma_period"), Some(&json!(10)));

        // Turning ADX back Off omits both keys cleanly.
        lab.set_adx_sma_mode(AdxSmaFilterMode::Off);
        let off_req = build_filtered_request(&lab, Some(Path::new("/nonexistent/dir")));
        assert!(!off_req.params.contains_key("adx_sma_mode"));
        assert!(!off_req.params.contains_key("adx_sma_period"));
    }

    #[test]
    fn metric_delta_formats_improvements_and_handles_nan_safely() {
        // Higher is better: Net PnL increase is Positive, decrease is Negative.
        assert_eq!(
            compute_metric_delta(Some(1000.0), Some(1250.5), DeltaFormat::Money, true),
            Some(MetricDelta {
                label: "+$250.50".to_string(),
                tone: DeltaTone::Positive,
            })
        );
        assert_eq!(
            compute_metric_delta(Some(1000.0), Some(800.0), DeltaFormat::Money, true),
            Some(MetricDelta {
                label: "-$200.00".to_string(),
                tone: DeltaTone::Negative,
            })
        );
        // Lower is better: Max DD reduction is Positive (green).
        assert_eq!(
            compute_metric_delta(Some(500.0), Some(320.0), DeltaFormat::Money, false),
            Some(MetricDelta {
                label: "-$180.00".to_string(),
                tone: DeltaTone::Positive,
            })
        );
        assert_eq!(
            compute_metric_delta(Some(500.0), Some(700.0), DeltaFormat::Money, false),
            Some(MetricDelta {
                label: "+$200.00".to_string(),
                tone: DeltaTone::Negative,
            })
        );
        // Win rate, ratio, count, neutral zero.
        assert_eq!(
            compute_metric_delta(Some(52.0), Some(56.5), DeltaFormat::PercentPoints, true),
            Some(MetricDelta {
                label: "+4.5%".to_string(),
                tone: DeltaTone::Positive,
            })
        );
        assert_eq!(
            compute_metric_delta(Some(1.5), Some(1.5), DeltaFormat::Ratio, true),
            Some(MetricDelta {
                label: "0.00".to_string(),
                tone: DeltaTone::Neutral,
            })
        );
        assert_eq!(
            compute_metric_delta(Some(42.0), Some(30.0), DeltaFormat::Count, true),
            Some(MetricDelta {
                label: "-12".to_string(),
                tone: DeltaTone::Negative,
            })
        );
        // NaN, infinity, and missing values return None cleanly.
        assert_eq!(
            compute_metric_delta(Some(f64::NAN), Some(10.0), DeltaFormat::Ratio, true),
            None
        );
        assert_eq!(
            compute_metric_delta(Some(10.0), Some(f64::INFINITY), DeltaFormat::Ratio, true),
            None
        );
        assert_eq!(
            compute_metric_delta(None, Some(10.0), DeltaFormat::Ratio, true),
            None
        );
    }

    #[test]
    fn metric_direction_arrows_and_nan_safety() {
        assert_eq!(
            compute_metric_direction(Some(100.0), Some(125.0)),
            Some(MetricDirection::Up)
        );
        assert_eq!(
            compute_metric_direction(Some(100.0), Some(75.0)),
            Some(MetricDirection::Down)
        );
        assert_eq!(MetricDirection::Up.symbol(), "↑");
        assert_eq!(MetricDirection::Down.symbol(), "↓");
        assert_eq!(compute_metric_direction(Some(1.5), Some(1.5)), None);
        assert_eq!(compute_metric_direction(Some(1.5), Some(1.5 + 1e-9)), None);
        assert_eq!(compute_metric_direction(Some(f64::NAN), Some(1.0)), None);
        assert_eq!(
            compute_metric_direction(Some(1.0), Some(f64::INFINITY)),
            None
        );
        assert_eq!(compute_metric_direction(None, Some(1.0)), None);
    }

    #[test]
    fn metric_direction_semantic_colors() {
        // Higher is better (e.g. Net PnL, Win Rate, NP/DD, K-Ratio, SQN, DSR).
        assert_eq!(
            MetricDirection::Up.color(MetricPolarity::HigherIsBetter),
            UP_FG
        );
        assert_eq!(
            MetricDirection::Down.color(MetricPolarity::HigherIsBetter),
            DOWN_FG
        );

        // Lower is better (Max DD): decreasing is green, increasing is red.
        assert_eq!(
            MetricDirection::Down.color(MetricPolarity::LowerIsBetter),
            UP_FG
        );
        assert_eq!(
            MetricDirection::Up.color(MetricPolarity::LowerIsBetter),
            DOWN_FG
        );

        // Neutral (Trades): both directions stay muted.
        assert_eq!(MetricDirection::Up.color(MetricPolarity::Neutral), MUTED);
        assert_eq!(MetricDirection::Down.color(MetricPolarity::Neutral), MUTED);

        // Equal or non-finite values omit the arrow altogether.
        assert!(metric_direction_arrow(
            compute_metric_direction(Some(10.0), Some(10.0)),
            MetricPolarity::HigherIsBetter
        )
        .is_none());
        assert!(metric_direction_arrow(
            compute_metric_direction(Some(f64::NAN), Some(5.0)),
            MetricPolarity::LowerIsBetter
        )
        .is_none());
        assert!(metric_direction_arrow(
            compute_metric_direction(Some(5.0), Some(f64::NEG_INFINITY)),
            MetricPolarity::Neutral
        )
        .is_none());
    }

    #[test]
    fn pick_and_clear_card_preserve_underlying_sweep_results() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("volatility_breakout");
        let r1 = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        let mut r2 = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        r2.params = Some(json!({
            "base_price": "session_open",
            "offset_mode": "prev_range",
            "k": 0.5
        }));
        state.set_cost_mode(CostMode::Cfd1Pt);
        let _sweep_req = state.begin_run().expect("sweep request");
        state.apply_run_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![r1, r2.clone()],
        }));
        state.pick_card(r2.clone());
        let lab = state.picked_lab.as_ref().expect("picked lab must be open");
        assert_eq!(lab.baseline, r2);
        assert_eq!(lab.cost_mode, CostMode::Cfd1Pt);
        // Underlying sweep results remain intact.
        assert!(matches!(state.run_state, RunState::Done(ref v) if v.len() == 2));

        // Begin and apply filtered run.
        let req = state.begin_filtered_run().expect("filtered request");
        assert_eq!(req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(req.params.get("filter_stage"), Some(&json!("filtered")));
        assert!(matches!(
            state.picked_lab.as_ref().unwrap().run_state,
            FilterRunState::Running
        ));

        let mut filtered_res = r2.clone();
        filtered_res.verdict = "Strong".to_string();
        state.apply_filtered_run_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![filtered_res],
        }));
        assert!(matches!(
            state.picked_lab.as_ref().unwrap().run_state,
            FilterRunState::Done(_)
        ));

        // Returning to Results clears picked_lab while keeping sweep results intact.
        state.clear_picked_card();
        assert!(state.picked_lab.is_none());
        assert!(matches!(state.run_state, RunState::Done(ref v) if v.len() == 2));
    }

    #[test]
    fn build_decompose_request_locks_params_and_resolves_parquet_paths() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "bajang_decompose_req_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create temp fortress dir");
        let xau_file = tmp_dir.join("xauusd_m5.parquet");
        std::fs::write(&xau_file, b"").expect("write dummy parquet");

        let mut baseline = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        baseline.params = Some(json!({
            "filter_stage": "unfiltered",
            "base_price": "session_open",
            "offset_mode": "atr",
            "atr_window": 14,
            "k": 0.75,
            "direction": "long",
            "exit_mode": "max_bars",
            "max_bars": 8,
            "weekend_exit": true
        }));

        let mut lab = FilterLabState::new(baseline, CostMode::Cfd1Pt);
        // Active weekday/ADX filters must NOT leak into decompose requests.
        lab.toggle_dow(0);
        lab.set_adx_sma_mode(AdxSmaFilterMode::Below);
        lab.set_adx_sma_period(20);

        let dow_req = build_decompose_request(&lab, "dow", Some(&tmp_dir));
        assert_eq!(dow_req.tickers, vec!["XAUUSD"]);
        assert_eq!(dow_req.strategy_ids, vec!["volatility_breakout"]);
        assert_eq!(dow_req.params.get("decompose"), Some(&json!("dow")));
        assert_eq!(dow_req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(dow_req.params.get("is_fraction"), Some(&json!(0.7)));
        assert_eq!(
            dow_req.params.get("base_price"),
            Some(&json!("session_open"))
        );
        assert_eq!(dow_req.params.get("offset_mode"), Some(&json!("atr")));
        assert_eq!(dow_req.params.get("atr_window"), Some(&json!(14)));
        assert_eq!(dow_req.params.get("k"), Some(&json!(0.75)));
        assert_eq!(dow_req.params.get("direction"), Some(&json!("long")));
        assert_eq!(dow_req.params.get("exit_mode"), Some(&json!("max_bars")));
        assert_eq!(dow_req.params.get("max_bars"), Some(&json!(8)));
        assert_eq!(dow_req.params.get("weekend_exit"), Some(&json!(true)));
        assert_eq!(
            dow_req.params.get("parquet_paths"),
            Some(&json!({ "XAUUSD": xau_file.to_string_lossy() }))
        );
        assert!(!dow_req.params.contains_key("exclude_dows"));
        assert!(!dow_req.params.contains_key("adx_sma_mode"));
        assert!(!dow_req.params.contains_key("adx_sma_period"));
        assert_eq!(dow_req.costs, CostMode::Cfd1Pt.to_cost_params());

        lab.set_cost_mode(CostMode::Gross0Pt);
        let adx_req = build_decompose_request(&lab, "adx", Some(&tmp_dir));
        assert_eq!(adx_req.params.get("decompose"), Some(&json!("adx")));
        assert_eq!(adx_req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(adx_req.params.get("is_fraction"), Some(&json!(0.7)));
        assert_eq!(adx_req.costs, CostMode::Gross0Pt.to_cost_params());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn adx_labels_and_mode_names_use_coiling_and_trending() {
        assert_eq!(AdxSmaFilterMode::Off.label(), "Off");
        assert_eq!(AdxSmaFilterMode::Below.label(), "Coiling");
        assert_eq!(AdxSmaFilterMode::Above.label(), "Trending");
        assert_eq!(
            AdxSmaFilterMode::ALL,
            &[
                AdxSmaFilterMode::Off,
                AdxSmaFilterMode::Below,
                AdxSmaFilterMode::Above
            ]
        );
        assert_eq!(format_adx_slice_label("below", 14), "Coiling · ADX(14)");
        assert_eq!(format_adx_slice_label("above", 20), "Trending · ADX(20)");
        assert_eq!(format_adx_slice_label("unknown", 10), "ADX(10)");

        let mut card = sample_result("US500", "volatility_breakout", "Screened", false);
        card.params = Some(json!({
            "adx_sma_mode": "below",
            "adx_sma_period": 30,
            "decompose_label": "Coiling (30)"
        }));
        assert_eq!(
            extract_adx_slice_params(&card),
            Some((AdxSmaFilterMode::Below, 30))
        );
    }

    #[test]
    fn dow_card_toggle_and_adx_slice_selection_stay_synced() {
        let baseline = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        let mut lab = FilterLabState::new(baseline, CostMode::Gross0Pt);

        // Weekday card index resolution from decompose_label and exclude_dows fallback.
        let mut wed_card = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        wed_card.params = Some(json!({
            "decompose_label": "Wed",
            "exclude_dows": [0, 1, 3, 4]
        }));
        assert_eq!(dow_index_for_card(&wed_card, 0), Some(2));
        assert_eq!(dow_label_for_index(2), "Wed");

        // Keep/Drop toggle updates enabled_dows and exclude_dows immediately.
        assert!(lab.is_dow_enabled(2));
        lab.toggle_dow(2);
        assert!(!lab.is_dow_enabled(2));
        assert_eq!(lab.exclude_dows(), vec![2]);
        lab.toggle_dow(2);
        assert!(lab.is_dow_enabled(2));
        assert!(lab.exclude_dows().is_empty());

        // ADX slice selection is mutually exclusive and clicking selected clears to Off.
        lab.toggle_adx_slice(AdxSmaFilterMode::Below, 14);
        assert_eq!(lab.adx_sma_mode, AdxSmaFilterMode::Below);
        assert_eq!(lab.adx_sma_period, 14);

        lab.toggle_adx_slice(AdxSmaFilterMode::Above, 20);
        assert_eq!(lab.adx_sma_mode, AdxSmaFilterMode::Above);
        assert_eq!(lab.adx_sma_period, 20);

        lab.toggle_adx_slice(AdxSmaFilterMode::Above, 20);
        assert_eq!(lab.adx_sma_mode, AdxSmaFilterMode::Off);
    }

    #[test]
    fn smart_cta_label_and_cost_basis_change_detection() {
        let baseline = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        let mut lab = FilterLabState::new(baseline, CostMode::Gross0Pt);

        assert_eq!(lab.baseline_cost_mode, CostMode::Gross0Pt);
        assert!(!lab.is_cost_basis_changed());
        assert!(!lab.has_modifications());
        assert_eq!(filter_lab_cta_label(&lab), "Run Full Audit");

        // Dropping a weekday switches CTA to Run Filtered Test.
        lab.toggle_dow(4);
        assert!(lab.has_modifications());
        assert_eq!(filter_lab_cta_label(&lab), "Run Filtered Test");
        lab.toggle_dow(4);
        assert_eq!(filter_lab_cta_label(&lab), "Run Full Audit");

        // Selecting an ADX slice switches CTA to Run Filtered Test.
        lab.toggle_adx_slice(AdxSmaFilterMode::Below, 10);
        assert_eq!(filter_lab_cta_label(&lab), "Run Filtered Test");
        lab.toggle_adx_slice(AdxSmaFilterMode::Below, 10);
        assert_eq!(filter_lab_cta_label(&lab), "Run Full Audit");

        // Changing cost mode marks cost basis changed and switches CTA.
        lab.set_cost_mode(CostMode::Cfd1Pt);
        assert!(lab.is_cost_basis_changed());
        assert_eq!(filter_lab_cta_label(&lab), "Run Filtered Test");
        lab.set_cost_mode(CostMode::Gross0Pt);
        assert!(!lab.is_cost_basis_changed());
        assert_eq!(filter_lab_cta_label(&lab), "Run Full Audit");

        // Running state overrides label.
        lab.run_state = FilterRunState::Running;
        assert_eq!(filter_lab_cta_label(&lab), "Running…");
    }

    #[test]
    fn decompose_scan_state_transitions_work_cleanly() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("volatility_breakout");
        let base = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        state.pick_card(base);

        // DOW scan flow.
        assert!(state.can_scan_dow());
        let dow_req = state.begin_dow_scan().expect("dow req");
        assert_eq!(dow_req.params.get("decompose"), Some(&json!("dow")));
        assert!(!state.can_scan_dow());
        state.apply_dow_scan_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![sample_result("XAUUSD", "volatility_breakout", "Screened", false)],
        }));
        assert!(state.can_scan_dow());
        assert!(matches!(
            state.picked_lab.as_ref().unwrap().dow_scan_state,
            DecomposeRunState::Done(ref v) if v.len() == 1
        ));

        // ADX scan flow.
        assert!(state.can_scan_adx());
        let adx_req = state.begin_adx_scan().expect("adx req");
        assert_eq!(adx_req.params.get("decompose"), Some(&json!("adx")));
        assert!(!state.can_scan_adx());
        state.apply_adx_scan_result(Err("boom".to_string()));
        assert!(state.can_scan_adx());
        assert!(matches!(
            state.picked_lab.as_ref().unwrap().adx_scan_state,
            DecomposeRunState::Error(ref e) if e == "boom"
        ));
    }

    #[test]
    fn pick_card_preserves_last_run_cost_mode_after_toolbar_toggle() {
        let mut state = StrategiesHomeState::new(true, Some("XAUUSD"));
        state.focus_strategy("volatility_breakout");
        state.set_cost_mode(CostMode::Gross0Pt);

        let sweep_req = state.begin_run().expect("begin sweep");
        assert_eq!(sweep_req.costs, CostMode::Gross0Pt.to_cost_params());
        assert_eq!(state.last_run_cost_mode, CostMode::Gross0Pt);

        let base = sample_result("XAUUSD", "volatility_breakout", "Screened", false);
        state.apply_run_result(Ok(EngineResponse {
            schema_version: "0.2.0".to_string(),
            results: vec![base.clone()],
        }));

        // User toggles toolbar cost mode AFTER the sweep finished without re-running.
        state.set_cost_mode(CostMode::Cfd1Pt);
        assert_eq!(state.cost_mode, CostMode::Cfd1Pt);
        assert_eq!(state.last_run_cost_mode, CostMode::Gross0Pt);

        // Picking a card must inherit the sweep's actual cost basis (Gross 0pt), not CFD 1pt.
        state.pick_card(base);
        let lab = state.picked_lab.as_ref().expect("picked lab");
        assert_eq!(lab.baseline_cost_mode, CostMode::Gross0Pt);
        assert_eq!(lab.cost_mode, CostMode::Gross0Pt);
        assert!(!lab.is_cost_basis_changed());
        assert_eq!(filter_lab_cta_label(lab), "Run Full Audit");
    }

    fn result_with_metrics(
        net_pnl: Value,
        np_dd: Value,
        max_dd: Value,
        k_ratio: Value,
    ) -> StrategyRunResult {
        let mut r = sample_result("XAUUSD", "volatility_breakout", "Acceptable", false);
        r.summary = json!({
            "total_net_pnl": net_pnl,
            "np_dd_ratio_net": np_dd,
            "max_drawdown_net": max_dd,
        });
        r.robustness = json!({
            "core_metrics": {
                "k_ratio": k_ratio,
            }
        });
        r
    }

    #[test]
    fn filter_comparison_improved_when_np_dd_up_dd_not_worse_and_pnl_or_k_up() {
        let base = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), json!(1.2));
        // Both pnl and k_ratio up, max_dd lower.
        let better_all = result_with_metrics(json!(140.0), json!(3.5), json!(40.0), json!(1.8));
        assert_eq!(
            filter_comparison_verdict(&base, &better_all),
            FilterComparison::Improved
        );
        // max_dd equal, net_pnl down slightly, k_ratio up -> still Improved per spec.
        let better_k_only = result_with_metrics(json!(95.0), json!(2.5), json!(50.0), json!(1.6));
        assert_eq!(
            filter_comparison_verdict(&base, &better_k_only),
            FilterComparison::Improved
        );
        // max_dd equal, k_ratio down slightly, net_pnl up -> still Improved per spec.
        let better_pnl_only = result_with_metrics(json!(120.0), json!(2.4), json!(50.0), json!(1.1));
        assert_eq!(
            filter_comparison_verdict(&base, &better_pnl_only),
            FilterComparison::Improved
        );
    }

    #[test]
    fn filter_comparison_worse_when_np_dd_down_and_pnl_or_dd_worse() {
        let base = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), json!(1.2));
        let worse_pnl = result_with_metrics(json!(70.0), json!(1.4), json!(50.0), json!(0.8));
        assert_eq!(
            filter_comparison_verdict(&base, &worse_pnl),
            FilterComparison::Worse
        );
        let worse_dd = result_with_metrics(json!(100.0), json!(1.6), json!(65.0), json!(1.2));
        assert_eq!(
            filter_comparison_verdict(&base, &worse_dd),
            FilterComparison::Worse
        );
    }

    #[test]
    fn filter_comparison_mixed_for_tradeoffs() {
        let base = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), json!(1.2));
        // np_dd up, but max_dd also worse -> trade-off.
        let np_dd_up_dd_worse =
            result_with_metrics(json!(160.0), json!(2.3), json!(70.0), json!(1.5));
        assert_eq!(
            filter_comparison_verdict(&base, &np_dd_up_dd_worse),
            FilterComparison::Mixed
        );
        // np_dd up and dd better, but neither k_ratio nor net_pnl improved -> trade-off.
        let neither_k_nor_pnl =
            result_with_metrics(json!(80.0), json!(2.2), json!(35.0), json!(1.0));
        assert_eq!(
            filter_comparison_verdict(&base, &neither_k_nor_pnl),
            FilterComparison::Mixed
        );
        // np_dd down, but net_pnl and max_dd both unchanged/better -> trade-off.
        let np_dd_down_only = result_with_metrics(json!(100.0), json!(1.8), json!(45.0), json!(1.2));
        assert_eq!(
            filter_comparison_verdict(&base, &np_dd_down_only),
            FilterComparison::Mixed
        );
    }

    #[test]
    fn filter_comparison_same_within_epsilon() {
        let base = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), json!(1.2));
        let identical = base.clone();
        assert_eq!(
            filter_comparison_verdict(&base, &identical),
            FilterComparison::Same
        );
        let tiny_jitter = result_with_metrics(
            json!(100.0 + 5e-7),
            json!(2.0 - 1e-7),
            json!(50.0 + 2e-7),
            json!(1.2 - 4e-7),
        );
        assert_eq!(
            filter_comparison_verdict(&base, &tiny_jitter),
            FilterComparison::Same
        );
    }

    #[test]
    fn filter_comparison_handles_missing_and_non_finite_values() {
        let base = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), json!(1.2));
        let missing_all = result_with_metrics(Value::Null, Value::Null, Value::Null, Value::Null);
        assert_eq!(
            filter_comparison_verdict(&base, &missing_all),
            FilterComparison::Mixed
        );

        let mut inf_res = result_with_metrics(json!(120.0), json!(2.5), json!(40.0), json!(1.5));
        inf_res.summary["np_dd_ratio_net"] = json!("Infinity");
        assert_eq!(
            filter_comparison_verdict(&base, &inf_res),
            FilterComparison::Mixed
        );

        let mut nan_base = base.clone();
        nan_base.summary["total_net_pnl"] = json!(f64::NAN);
        let mut nan_filt = base.clone();
        nan_filt.summary["total_net_pnl"] = json!(f64::NAN);
        // Remaining 3 finite metrics are identical -> Same.
        assert_eq!(
            filter_comparison_verdict(&nan_base, &nan_filt),
            FilterComparison::Same
        );

        // Missing k_ratio in both with identical summary metrics -> Same.
        let b_no_k = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), Value::Null);
        let f_no_k = result_with_metrics(json!(100.0), json!(2.0), json!(50.0), Value::Null);
        assert_eq!(
            filter_comparison_verdict(&b_no_k, &f_no_k),
            FilterComparison::Same
        );
    }

    #[test]
    fn filter_comparison_labels_and_distinct_colors() {
        assert_eq!(FilterComparison::Improved.label(), "Improved");
        assert_eq!(FilterComparison::Mixed.label(), "Mixed");
        assert_eq!(FilterComparison::Worse.label(), "Worse");
        assert_eq!(FilterComparison::Same.label(), "Same");
        assert_ne!(
            FilterComparison::Improved.colors(),
            FilterComparison::Worse.colors()
        );
        assert_ne!(
            FilterComparison::Mixed.colors(),
            FilterComparison::Same.colors()
        );
    }

    #[test]
    fn quant_snapshot_formats_volatility_breakout_filtered_result() {
        let result = StrategyRunResult {
            ticker: "XAUUSD".to_string(),
            strategy_id: "volatility_breakout".to_string(),
            params: Some(json!({
                "base_price": "session_open",
                "offset_mode": "prev_range",
                "k": 0.5,
                "direction": "both",
                "exit_mode": "eod",
                "filter_stage": "filtered",
                "exclude_dows": [0, 1, 4],
                "adx_sma_mode": "above",
                "adx_sma_period": 14,
            })),
            is_split_index: Some(100),
            run_meta: Some(json!({
                "costs": {
                    "spread": 0.5,
                    "slippage": 0.25,
                    "commission_per_side": 0.0
                }
            })),
            data_source: None,
            warning: None,
            summary: json!({
                "total_net_pnl": 1640.80,
                "np_dd": 3.91,
                "win_rate_pct": 26.8,
                "max_drawdown": -419.50,
                "num_trades": 2938
            }),
            robustness: json!({}),
            verdict: "PROMISING".to_string(),
            trades: json!([]),
            equity: json!([]),
            chart_payload: ChartPayload::default(),
        };

        let handoff =
            build_chart_handoff_with_cost(&result, &["XAUUSD"], Some(CostMode::Gross0Pt));
        let snap = &handoff.snapshot;

        assert_eq!(snap.ticker, "XAUUSD");
        assert_eq!(snap.strategy_label, "Volatility Breakout");
        assert_eq!(snap.filter_stage, "Filtered");
        assert_eq!(snap.active_days_label, "Wed, Thu");
        assert_eq!(snap.adx_filter_label.as_deref(), Some("Trending · ADX(14)"));
        // run_meta wins over fallback CostMode::Gross0Pt so provenance never drifts.
        assert_eq!(snap.cost_label.as_deref(), Some("CFD 1pt"));
        assert_eq!(snap.trades.as_deref(), Some("2938"));
        assert!(snap.np_dd.is_some());
        assert!(snap.win_rate.is_some());

        let pills = format_param_pills(&snap.strategy_id, snap.params.as_ref());
        assert!(pills
            .iter()
            .any(|p| p.key == Some("Base:") && p.value == "Session Open"));
        assert!(pills
            .iter()
            .any(|p| p.key == Some("Offset:") && p.value == "Prev Range"));
        assert!(pills.iter().any(|p| p.key == Some("k:") && p.value == "0.50"));
        assert!(pills.iter().any(|p| p.key == Some("Dir:") && p.value == "Both"));
        assert!(pills.iter().any(|p| p.key == Some("Exit:") && p.value == "EOD"));
    }

    #[test]
    fn quant_snapshot_formats_initial_balance_result() {
        let result = StrategyRunResult {
            ticker: "US500".to_string(),
            strategy_id: "ib_breakout".to_string(),
            params: Some(json!({
                "ib_mode": "breakout",
                "ib_bars": 12,
                "stop_r": 1.0,
            })),
            is_split_index: None,
            run_meta: Some(json!({
                "costs": {
                    "spread": 0.0,
                    "slippage": 0.0,
                    "commission_per_side": 0.0
                }
            })),
            data_source: None,
            warning: None,
            summary: json!({}),
            robustness: json!({}),
            verdict: "ROBUST".to_string(),
            trades: json!([]),
            equity: json!([]),
            chart_payload: ChartPayload::default(),
        };

        let snap = QuantChartSnapshot::from_result(&result, None);
        assert_eq!(snap.strategy_label, "Initial Balance");
        assert_eq!(snap.filter_stage, "Unfiltered");
        assert_eq!(snap.active_days_label, "All Days");
        assert_eq!(snap.adx_filter_label, None);
        assert_eq!(snap.cost_label.as_deref(), Some("Gross 0pt"));

        let pills = format_param_pills(&snap.strategy_id, snap.params.as_ref());
        assert!(pills
            .iter()
            .any(|p| p.key == Some("Mode:") && p.value == "Breakout"));
        assert!(pills
            .iter()
            .any(|p| p.key == Some("IB:") && p.value == "12 bars"));
        assert!(pills
            .iter()
            .any(|p| p.key == Some("Stop:") && p.value == "1.00R"));
    }

    #[test]
    fn active_days_label_inverts_exclude_dows_safely() {
        assert_eq!(active_days_label(None), "All Days");
        assert_eq!(active_days_label(Some(&json!({}))), "All Days");
        assert_eq!(
            active_days_label(Some(&json!({ "exclude_dows": [] }))),
            "All Days"
        );
        assert_eq!(
            active_days_label(Some(&json!({ "exclude_dows": [0, 1, 4] }))),
            "Wed, Thu"
        );
        assert_eq!(
            active_days_label(Some(&json!({ "exclude_dows": [2] }))),
            "Mon, Tue, Thu, Fri"
        );
        assert_eq!(
            active_days_label(Some(&json!({ "exclude_dows": [0, 1, 2, 3, 4] }))),
            "No Days"
        );
        // Out-of-range weekend indices are ignored cleanly.
        assert_eq!(
            active_days_label(Some(&json!({ "exclude_dows": [5, 6] }))),
            "All Days"
        );
    }

    #[test]
    fn cost_label_derives_from_run_meta_before_fallback() {
        let nested_gross = json!({
            "costs": { "spread": 0.0, "slippage": 0.0, "commission_per_side": 0.0 }
        });
        assert_eq!(
            derive_cost_label(Some(&nested_gross), Some(CostMode::Cfd1Pt)).as_deref(),
            Some("Gross 0pt")
        );

        let nested_cfd = json!({
            "costs": { "spread": 0.5, "slippage": 0.25, "commission_per_side": 0.0 }
        });
        assert_eq!(
            derive_cost_label(Some(&nested_cfd), Some(CostMode::Gross0Pt)).as_deref(),
            Some("CFD 1pt")
        );

        let flat_custom = json!({ "spread": 1.2, "slippage": 0.4 });
        assert_eq!(
            derive_cost_label(Some(&flat_custom), Some(CostMode::Gross0Pt)).as_deref(),
            Some("1.2sp / 0.4sl")
        );

        // Fallback only used when run_meta has no cost metadata at all.
        assert_eq!(
            derive_cost_label(Some(&json!({ "bars": 5000 })), Some(CostMode::Cfd1Pt)).as_deref(),
            Some("CFD 1pt")
        );
        assert_eq!(derive_cost_label(None, None), None);
    }

    #[test]
    fn gold_box_build_request_locks_xauusd_and_resolves_parquet() {
        let dir = std::env::temp_dir().join(format!(
            "bajang_gold_box_req_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let parquet = dir.join("xauusd_m5.parquet");
        std::fs::write(&parquet, b"stub").expect("write stub parquet");

        let mut state = StrategiesHomeState::new(true, Some("EURUSD"));
        state.set_run_mode(RunMode::GridSweep);
        state.set_cost_mode(CostMode::Cfd1Pt);
        state.focus_strategy(GOLD_BOX_ID);

        assert!(show_gold_box_workspace(&state));
        assert!(!show_vb_workspace(&state));
        assert!(!show_ib_workspace(&state));
        assert!(state.can_run_report());
        assert_eq!(run_button_label(&state, false), "Run Backtest");
        assert_eq!(active_strategy_title(&state), "Gold Box");

        let req = state
            .build_request_with_parquet_dir(Some(&dir))
            .expect("gold_box request");
        assert_eq!(req.strategy_ids, vec!["gold_box"]);
        assert_eq!(req.tickers, vec!["XAUUSD"]);
        assert_eq!(req.params.get("sweep"), Some(&json!(false)));
        assert_eq!(req.params.get("is_fraction"), Some(&json!(0.7)));
        assert_eq!(
            req.params
                .get("parquet_paths")
                .and_then(|v| v.get("XAUUSD"))
                .and_then(Value::as_str),
            Some(parquet.to_string_lossy().as_ref())
        );
        assert_eq!(req.costs, CostParams::default());

        // VB/IB ticker selection remains completely isolated.
        assert!(state.selected_tickers.contains("EURUSD"));
        assert!(!state.selected_tickers.contains("XAUUSD"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gold_box_param_pills_render_fixed_spec_without_vb_or_ib_leak() {
        let mixed_params = json!({
            "base_price": "session_open",
            "offset_mode": "atr",
            "ib_mode": "both",
            "ib_bars": 12,
            "exclude_dows": [0, 4]
        });
        let pills = format_param_pills(GOLD_BOX_ID, Some(&mixed_params));
        let rendered: Vec<(Option<&'static str>, &str)> =
            pills.iter().map(|p| (p.key, p.value.as_str())).collect();
        assert_eq!(
            rendered,
            vec![
                (Some("Clock:"), "NY+7"),
                (Some("Box:"), "03:05–06:05"),
                (Some("Exit:"), "18:55"),
                (Some("Stop:"), "1%"),
                (None, "1/Day"),
            ]
        );
    }

    #[test]
    fn launch_screen_lists_three_strategies_and_isolates_gold_box() {
        let sidecar = vec![
            sample_descriptor("volatility_breakout", "Volatility Breakout", "Breakout model"),
            sample_descriptor("initial_balance", "Initial Balance", "IB model"),
        ];
        let cards = launch_screen_strategies(&sidecar);
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].id, "volatility_breakout");
        assert_eq!(cards[1].id, "initial_balance");
        assert_eq!(cards[2].id, "gold_box");
        assert_eq!(cards[2].name, "Gold Box");
        assert_eq!(
            format_strategy_category_label(&cards[2].category),
            "XAUUSD Only"
        );
        assert_eq!(cards[2].description, GOLD_BOX_DESCRIPTION);

        // Deduplicates if sidecar already returns gold_box.
        let mut with_gb = sidecar.clone();
        with_gb.push(sample_descriptor("gold_box", "Gold Box", "Old desc"));
        let deduped = launch_screen_strategies(&with_gb);
        assert_eq!(deduped.len(), 3);
        assert_eq!(
            deduped.iter().filter(|d| d.id == "gold_box").count(),
            1
        );

        // Opening Gold Box clears stale VB/IB run state without mutating VB/IB params or tickers.
        let mut state = StrategiesHomeState::new(true, Some("US500"));
        state.breakout_params.atr_window = 14;
        state.ib_params.ib_bars = 18;
        state.focus_strategy("volatility_breakout");
        state.run_state = RunState::Done(vec![sample_result(
            "US500",
            "volatility_breakout",
            "Strong",
            false,
        )]);

        state.focus_strategy("gold_box");
        assert_eq!(state.active_strategy(), Some("gold_box"));
        assert!(matches!(state.run_state, RunState::Idle));
        assert_eq!(state.breakout_params.atr_window, 14);
        assert_eq!(state.ib_params.ib_bars, 18);
        assert!(state.selected_tickers.contains("US500"));

        let gb_handoff =
            build_chart_handoff(&sample_result("XAUUSD", "gold_box", "Screened", true), &["XAUUSD"]);
        assert_eq!(gb_handoff.study_match, StudyMatch::GoldBox);
        assert!(!gb_handoff.volatility_breakout);
        assert!(!gb_handoff.enable_ib_overlays);
    }

    fn assert_no_forbidden_terms(label: &str) {
        let words: Vec<String> = label
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_ascii_lowercase())
            .collect();
        for forbidden in ["poi", "stretch", "sfb", "dow"] {
            assert!(
                !words.iter().any(|w| w == forbidden),
                "forbidden term '{forbidden}' in '{label}'"
            );
        }
    }

    #[test]
    fn all_base_price_and_offset_ids_match_backend_and_have_clean_labels() {
        let expected_base_ids = [
            "session_open",
            "prev_close",
            "prev_high",
            "prev_low",
            "hl_last_day",
            "hl_today",
            "hl_today_reverse",
            "highest_high",
            "lowest_low",
            "opening_bar",
            "opening_gap",
            "prev_bar_high",
            "prev_bar_low",
            "midpoint",
            "pivot_points",
            "bollinger_bands",
            "sma",
            "ema",
            "ma_median",
            "ema_median",
        ];
        assert_eq!(BasePrice::ALL.len(), expected_base_ids.len());
        for (variant, expected_id) in BasePrice::ALL.iter().copied().zip(expected_base_ids) {
            assert_eq!(variant.as_str(), expected_id);
            assert_eq!(BasePrice::from_id(expected_id), Some(variant));
            assert_no_forbidden_terms(variant.label());
        }

        let expected_offset_ids = [
            "atr",
            "prev_range",
            "sheldon",
            "crabel",
            "true_range",
            "stddev_closes",
            "channel_width",
        ];
        assert_eq!(OffsetMode::ALL.len(), expected_offset_ids.len());
        for (variant, expected_id) in OffsetMode::ALL.iter().copied().zip(expected_offset_ids) {
            assert_eq!(variant.as_str(), expected_id);
            assert_eq!(OffsetMode::from_id(expected_id), Some(variant));
            assert_no_forbidden_terms(variant.label());
        }
    }

    #[test]
    fn engine_request_and_pills_emit_all_new_base_price_and_offset_blocks() {
        let mut state = StrategiesHomeState::new(true, Some("US500"));
        state.focus_strategy("breakout");

        for base in BasePrice::ALL.iter().copied() {
            state.set_base_price(base);
            let req = state.build_request().unwrap();
            let serialized = serde_json::to_value(&req).unwrap();
            assert_eq!(
                serialized["params"]["base_price"],
                json!(base.as_str()),
                "EngineRequest must serialize base_price={}",
                base.as_str()
            );

            let pills = format_param_pills("breakout", Some(&serialized["params"]));
            let base_pill = pills
                .iter()
                .find(|p| p.key == Some("Base:"))
                .expect("expected Base: pill");
            assert_eq!(base_pill.value, base.label());

            let chips = format_param_chips("breakout", Some(&serialized["params"]));
            assert!(chips[0].contains(base.label()));
        }

        for offset in OffsetMode::ALL.iter().copied() {
            state.set_offset_mode(offset);
            let req = state.build_request().unwrap();
            let serialized = serde_json::to_value(&req).unwrap();
            assert_eq!(
                serialized["params"]["offset_mode"],
                json!(offset.as_str()),
                "EngineRequest must serialize offset_mode={}",
                offset.as_str()
            );

            let pills = format_param_pills("breakout", Some(&serialized["params"]));
            let offset_pill = pills
                .iter()
                .find(|p| p.key == Some("Offset:"))
                .expect("expected Offset: pill");
            if offset == OffsetMode::Atr {
                assert_eq!(offset_pill.value, "ATR(5)");
            } else {
                assert_eq!(offset_pill.value, offset.label());
            }
        }

        // Spot-check example from spec: Base: Pivot Points, Offset: True Range.
        let sample = json!({
            "base_price": "pivot_points",
            "offset_mode": "true_range",
            "k": 0.5,
            "direction": "both",
            "exit_mode": "eod"
        });
        let pills = format_param_pills("breakout", Some(&sample));
        assert!(pills.iter().any(|p| p.key == Some("Base:") && p.value == "Pivot Points"));
        assert!(pills.iter().any(|p| p.key == Some("Offset:") && p.value == "True Range"));
    }

    #[test]
    fn base_price_and_offset_dropdowns_are_mutually_exclusive_and_close_on_select() {
        let mut state = StrategiesHomeState::new(true, Some("US500"));
        assert!(!state.base_price_dropdown_open);
        assert!(!state.offset_mode_dropdown_open);

        state.toggle_base_price_dropdown();
        assert!(state.base_price_dropdown_open);
        assert!(!state.offset_mode_dropdown_open);

        state.toggle_offset_mode_dropdown();
        assert!(!state.base_price_dropdown_open);
        assert!(state.offset_mode_dropdown_open);

        state.toggle_sort_dropdown();
        assert!(state.sort_dropdown_open);
        assert!(!state.offset_mode_dropdown_open);

        state.toggle_base_price_dropdown();
        assert!(state.base_price_dropdown_open);
        assert!(!state.sort_dropdown_open);

        state.select_base_price(BasePrice::PivotPoints);
        assert_eq!(state.breakout_params.base_price, BasePrice::PivotPoints);
        assert!(!state.base_price_dropdown_open);

        state.toggle_offset_mode_dropdown();
        state.select_offset_mode(OffsetMode::TrueRange);
        assert_eq!(state.breakout_params.offset_mode, OffsetMode::TrueRange);
        assert!(!state.offset_mode_dropdown_open);

        state.toggle_base_price_dropdown();
        state.close_dropdowns();
        assert!(!state.base_price_dropdown_open);
        assert!(!state.offset_mode_dropdown_open);
    }
}
