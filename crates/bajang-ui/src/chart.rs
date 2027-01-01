//! Native GPUI GPU-accelerated candlestick chart wired to `bajang-data`.
//!
//! Renders OHLC candles, an auto-hiding volume histogram, right-side price
//! axis, bottom time axis, grid lines, and an interactive crosshair HUD using
//! GPUI's `canvas()` + `paint_quad()` with zero WebView overhead.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use bajang_core::gap_fill::StudyStatus;
use bajang_core::indicators::{
    atr, bollinger, ema, macd, rsi, sma, vwap, BollingerBands, MacdResult, MacdVariant,
};
use bajang_core::macdv::{compute_macdv, MacdVConfig, MacdVSeries};
use bajang_core::patterns::CandleDirection;
use bajang_core::power_hour::PowerHourOutcome;
use bajang_core::profile::{compute_volume_profile, VolumeProfile};
use bajang_core::stretch::{
    aggregate_ny_days, compute_stretch_series, evaluate_breakout_filters, BreakoutFilter,
    ReferenceAnchor, StretchSpec,
};
use bajang_core::studies::{Outcome, Study};
use bajang_core::vwap::{compute_session_vwap, VwapAnchor, VwapResult};
use bajang_data::binance::{
    default_binance_watchlist, normalize_binance_symbol, sync_binance_to_parquet,
};
use bajang_data::catalog::{
    default_data_root, infer_asset_class, is_yahoo_allowed, parquet_path_for, DataProvider,
};
use bajang_data::fortress::{
    bars_have_volume, discover_fortress_assets, fortress_asset_stem, load_fortress_bars,
    resample_bars, resolve_fortress_parquet_path, resolve_fortress_updater_bin, StatsWindow,
};
use bajang_data::oanda::read_bars_parquet;
use bajang_data::yahoo::fetch_yahoo_bars;
use bajang_data::{Bar, Timeframe};
use gpui::prelude::*;
use gpui::*;

use crate::drawings::{Drawing, DrawingAction, DrawingStore, DrawingTool};
use crate::drill::{
    band_x_span, can_drill_from, drill_ray_end_ts, drill_ray_x_span, format_demarker_label,
    format_drill_tooltip, frame_viewport_for_drill, htf_boundary_demarkers, lower_timeframes,
    pin_hl_to_store, timeframe_badge, DrillAction, DrillContext,
};
use crate::extra_studies::{
    ib_study_status, paint_gap_fill, paint_ib_quadrants_and_ext, paint_midnight_open,
    paint_session_pivots, paint_weekly_open, status_meta, to_ohlcv_bars, ExtraStudy,
    ExtraStudyData,
};
use crate::indicator_ui::{IndicatorInstance, IndicatorListState, IndicatorType, MaKind};
use crate::overlays::{
    compute_gold_box_windows, compute_overlays, format_header_badge, map_overlay_indices,
    new_york_close_utc, paint_gold_boxes, paint_overlay_lines_and_markers,
    paint_selected_overlay_levels, paint_session_boxes, study_style, visible_overlay_levels,
    with_alpha, OverlayComputation, OverlayLevels, OverlayToggles, StudyOverlayStyle,
    DEFAULT_IB_BARS, GOLD_BOX_END_LABEL, GOLD_BOX_EXIT_LABEL, GOLD_BOX_START_LABEL,
    GOLD_BOX_STOP_PCT,
};

fn latest_overlays_by_session(
    overlays: &[crate::overlays::IbOverlay],
    london_enabled: bool,
    new_york_enabled: bool,
) -> (
    Option<&crate::overlays::IbOverlay>,
    Option<&crate::overlays::IbOverlay>,
) {
    let latest_for = |session: &str, enabled: bool| {
        enabled
            .then(|| {
                overlays
                    .iter()
                    .filter(|overlay| overlay.study_label == session)
                    .max_by_key(|overlay| (overlay.ib_start_idx, overlay.session_end_idx))
            })
            .flatten()
    };
    (
        latest_for("London", london_enabled),
        latest_for("New York", new_york_enabled),
    )
}
fn compute_chart_breakouts(
    bars: &[bajang_core::indicators::OhlcvBar],
    anchor: ReferenceAnchor,
    stretch: StretchSpec,
    pair: bajang_core::sessions::SessionPair,
    filter: BreakoutFilter,
) -> Vec<crate::overlays::BreakoutSegment> {
    let days = aggregate_ny_days(bars);
    let keep: std::collections::HashSet<i64> = days
        .iter()
        .zip(evaluate_breakout_filters(&days, filter))
        .filter_map(|(day, pass)| pass.then_some(day.day_key))
        .collect();
    crate::overlays::compute_breakout_segments(bars, &days, anchor, stretch, pair)
        .into_iter()
        .filter(|segment| keep.contains(&segment.day_key))
        .collect()
}

use crate::persist::ChartTemplate;
use crate::theme::{
    c, dropdown_ok_footer, ACCENT, ACCENT_DARK, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG,
    NEUTRAL_FG, ROW_ALT, SCREENED_BG, SCREENED_FG, TEXT, UP_BG, UP_FG, WARN_BG, WARN_FG,
};

// ---------------------------------------------------------------- palette ---

pub const BULL_COLOR: Rgba = c(0x34d399);
pub const BEAR_COLOR: Rgba = c(0xf87171);
const GRID_COLOR: Rgba = c(0x202635);
const AXIS_LINE_COLOR: Rgba = c(0x2e3547);
const CROSSHAIR_COLOR: Rgba = Rgba {
    r: 0.55,
    g: 0.60,
    b: 0.72,
    a: 0.55,
};
const BULL_VOL_COLOR: Rgba = Rgba {
    r: 0x34 as f32 / 255.0,
    g: 0xd3 as f32 / 255.0,
    b: 0x99 as f32 / 255.0,
    a: 0.35,
};
const BEAR_VOL_COLOR: Rgba = Rgba {
    r: 0xf8 as f32 / 255.0,
    g: 0x71 as f32 / 255.0,
    b: 0x71 as f32 / 255.0,
    a: 0.35,
};

// ---------------------------------------------------------------- presets ---

pub struct SymbolPreset {
    pub ticker: String,
    pub label: String,
}

/// Starter Yahoo Finance tickers for Equities & ETFs.
pub const STARTER_YAHOO_SYMBOLS: &[(&str, &str)] = &[
    ("SPY", "SPDR S&P 500"),
    ("QQQ", "Invesco QQQ"),
    ("AAPL", "Apple"),
    ("MSFT", "Microsoft"),
    ("NVDA", "Nvidia"),
    ("TSLA", "Tesla"),
    ("AMZN", "Amazon"),
    ("META", "Meta"),
];

/// Fast initial history window for first-time Binance M5 sync (~10 days / ~2,880 bars).
pub const BINANCE_INITIAL_LOOKBACK_MS: i64 = 10 * 86_400 * 1_000;
/// Maximum pagination requests for initial fast Binance sync.
pub const BINANCE_INITIAL_MAX_PAGES: usize = 3;
/// Maximum pagination requests for explicit manual Binance sync.
pub const BINANCE_SYNC_MAX_PAGES: usize = 10;
/// HTTP request timeout in milliseconds for Binance public kline requests.
pub const BINANCE_REQUEST_TIMEOUT_MS: u64 = 15_000;

/// Human-readable display label for a default Binance watchlist symbol.
pub fn binance_symbol_label(symbol: &str) -> &'static str {
    match symbol.trim().to_ascii_uppercase().as_str() {
        "BTCUSDT" => "Bitcoin",
        "ETHUSDT" => "Ethereum",
        "SOLUSDT" => "Solana",
        "BNBUSDT" => "BNB",
        "XRPUSDT" => "XRP",
        "ADAUSDT" => "Cardano",
        "DOGEUSDT" => "Dogecoin",
        "AVAXUSDT" => "Avalanche",
        "LINKUSDT" => "Chainlink",
        "DOTUSDT" => "Polkadot",
        _ => "Crypto",
    }
}

/// Return `true` when `symbol` matches an entry in [`default_binance_watchlist`] (case-insensitive).
pub fn is_binance_watchlist_symbol(symbol: &str) -> bool {
    let trimmed = symbol.trim();
    default_binance_watchlist()
        .iter()
        .any(|s| s.eq_ignore_ascii_case(trimmed))
}

/// Resolve the canonical local Parquet path for a Binance M5 symbol:
/// `<data_root>/binance/m5/<symbol_lower>_m5.parquet`.
pub fn resolve_binance_parquet_path(
    data_root: &std::path::Path,
    symbol: &str,
) -> std::path::PathBuf {
    parquet_path_for(
        data_root,
        DataProvider::Binance,
        "m5",
        &normalize_binance_symbol(symbol),
    )
}

/// Result of resolving a symbol submitted via the Manual Chart ticker search box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickerSubmitResult {
    Fortress { index: usize, symbol: String },
    Binance { symbol: String },
    Yahoo { symbol: String, added: bool },
    Blocked(String),
    Empty,
}

/// Interactive actions emitted by the Manual Chart grouped ticker dropdown.
#[derive(Debug, Clone)]
pub enum TickerDropdownAction {
    FocusSearch,
    SubmitQuery,
    SelectYahoo(String),
    SelectBinance(String),
    RemoveCustomYahoo(String),
}

/// Filter discovered Fortress presets by case-insensitive substring match against ticker or label.
pub fn filter_fortress_presets<'a>(
    presets: &'a [SymbolPreset],
    query: &str,
) -> Vec<(usize, &'a SymbolPreset)> {
    let q = query.trim().to_ascii_lowercase();
    presets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            q.is_empty()
                || p.ticker.to_ascii_lowercase().contains(&q)
                || p.label.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// Filter starter + user-added Yahoo symbols by case-insensitive substring match.
/// Returns `(symbol, label, is_custom)`.
pub fn filter_yahoo_symbols(custom: &[String], query: &str) -> Vec<(String, String, bool)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for &(sym, label) in STARTER_YAHOO_SYMBOLS {
        if q.is_empty()
            || sym.to_ascii_lowercase().contains(&q)
            || label.to_ascii_lowercase().contains(&q)
        {
            out.push((sym.to_string(), label.to_string(), false));
        }
    }
    for sym in custom {
        if STARTER_YAHOO_SYMBOLS
            .iter()
            .any(|(s, _)| s.eq_ignore_ascii_case(sym))
        {
            continue;
        }
        if q.is_empty() || sym.to_ascii_lowercase().contains(&q) {
            out.push((sym.clone(), "Custom".to_string(), true));
        }
    }
    out
}

/// Filter default Binance watchlist symbols by case-insensitive substring match
/// against ticker or display label.
pub fn filter_binance_symbols(query: &str) -> Vec<&'static str> {
    let q = query.trim().to_ascii_lowercase();
    default_binance_watchlist()
        .into_iter()
        .filter(|&sym| {
            q.is_empty()
                || sym.to_ascii_lowercase().contains(&q)
                || binance_symbol_label(sym).to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// Return the uppercased query when it is non-empty and does not exactly match
/// any Fortress preset, Binance watchlist symbol, starter Yahoo symbol, or custom Yahoo symbol.
pub fn should_show_add_yahoo_row(
    query: &str,
    fortress_presets: &[SymbolPreset],
    custom_yahoo_symbols: &[String],
) -> Option<String> {
    let sym = query.trim().to_ascii_uppercase();
    if sym.is_empty() {
        return None;
    }
    let in_fortress = fortress_presets
        .iter()
        .any(|p| p.ticker.eq_ignore_ascii_case(&sym));
    let in_binance = is_binance_watchlist_symbol(&sym);
    let in_starters = STARTER_YAHOO_SYMBOLS
        .iter()
        .any(|(s, _)| s.eq_ignore_ascii_case(&sym));
    let in_custom = custom_yahoo_symbols
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&sym));
    if in_fortress || in_binance || in_starters || in_custom {
        None
    } else {
        Some(sym)
    }
}

/// Resolve a submitted ticker query from the Manual Chart dropdown.
///
/// - Exact match in `fortress_presets` routes directly to Fortress.
/// - Exact match in `default_binance_watchlist()` routes directly to Binance.
/// - FX/Metal/CFD symbols blocked by the Yahoo guard return a clear inline error.
/// - Valid Stock/ETF/Future/Index/Crypto symbols route to Yahoo and are appended
///   to `custom_yahoo_symbols` when not already in starters or custom list.
pub fn resolve_ticker_submit(
    query: &str,
    fortress_presets: &[SymbolPreset],
    custom_yahoo_symbols: &mut Vec<String>,
) -> TickerSubmitResult {
    let sym = query.trim().to_ascii_uppercase();
    if sym.is_empty() {
        return TickerSubmitResult::Empty;
    }
    if let Some((index, preset)) = fortress_presets
        .iter()
        .enumerate()
        .find(|(_, p)| p.ticker.eq_ignore_ascii_case(&sym))
    {
        return TickerSubmitResult::Fortress {
            index,
            symbol: preset.ticker.clone(),
        };
    }
    if is_binance_watchlist_symbol(&sym) {
        return TickerSubmitResult::Binance { symbol: sym };
    }
    let class = infer_asset_class(&sym);
    if !is_yahoo_allowed(class) {
        return TickerSubmitResult::Blocked(
            "FX/Gold/CFD symbols use Fortress/Dukascopy, not Yahoo.".to_string(),
        );
    }
    let in_starters = STARTER_YAHOO_SYMBOLS
        .iter()
        .any(|(s, _)| s.eq_ignore_ascii_case(&sym));
    let in_custom = custom_yahoo_symbols
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&sym));
    let added = if !in_starters && !in_custom {
        custom_yahoo_symbols.push(sym.clone());
        true
    } else {
        false
    };
    TickerSubmitResult::Yahoo { symbol: sym, added }
}

pub fn symbol_presets() -> Vec<SymbolPreset> {
    discover_fortress_assets(None)
        .into_iter()
        .map(|asset| SymbolPreset {
            ticker: asset.symbol,
            label: asset.label,
        })
        .collect()
}

pub const TIMEFRAME_PRESETS: &[(&str, Timeframe)] = &[
    ("5m", Timeframe::M5),
    ("15m", Timeframe::M15),
    ("1h", Timeframe::H1),
    ("4h", Timeframe::H4),
    ("1d", Timeframe::D1),
];

pub fn sessions_allowed_for_tf(tf: Timeframe) -> bool {
    matches!(tf, Timeframe::M5 | Timeframe::M15 | Timeframe::H1)
}

/// Intraday IB studies are visible through 1h and hidden on 4h/1d.
pub fn studies_allowed_for_tf(tf: Timeframe) -> bool {
    matches!(tf, Timeframe::M5 | Timeframe::M15 | Timeframe::H1)
}

pub fn weekly_demarkers_allowed_for_tf(tf: Timeframe) -> bool {
    matches!(tf, Timeframe::H1 | Timeframe::H4)
}

pub fn daily_demarkers_allowed_for_tf(tf: Timeframe) -> bool {
    matches!(
        tf,
        Timeframe::M5 | Timeframe::M15 | Timeframe::H1 | Timeframe::H4
    )
}

/// Return indices where bars cross a New York trading-day boundary (17:00 ET).
pub fn daily_demarker_indices(bars: &[Bar]) -> Vec<usize> {
    let trading_day = |ts: i64| {
        let utc_day = ts.div_euclid(86_400);
        if ts >= new_york_close_utc(utc_day) {
            utc_day
        } else {
            utc_day - 1
        }
    };
    bars.windows(2)
        .enumerate()
        .filter_map(|(idx, pair)| {
            (trading_day(pair[0].timestamp) != trading_day(pair[1].timestamp)).then_some(idx + 1)
        })
        .collect()
}

/// Return bar indices at Monday-anchored UTC week boundaries.
pub fn weekly_demarker_indices(bars: &[Bar]) -> Vec<usize> {
    bars.windows(2)
        .enumerate()
        .filter_map(|(idx, pair)| {
            let week = |ts: i64| (ts.div_euclid(86_400) + 3).div_euclid(7);
            (week(pair[0].timestamp) != week(pair[1].timestamp)).then_some(idx + 1)
        })
        .collect()
}

pub const DEFAULT_VISIBLE_BARS: usize = 290;
pub const MIN_VISIBLE_BARS: usize = 12;
pub const MAX_VISIBLE_BARS: usize = 400;

const PRICE_AXIS_WIDTH: f32 = 74.0;
const TIME_AXIS_HEIGHT: f32 = 22.0;
const PAD_TOP: f32 = 10.0;
const PAD_LEFT: f32 = 8.0;
const VOL_HEIGHT_FRAC: f32 = 0.18;

// ------------------------------------------------------------- indicators ---
#[derive(Debug, Clone, Copy)]
pub enum IndicatorAction {
    AddMa,
    AddVwap,
    AddAtr,
    AddRsi,
    AddBb,
    AddMacd,
    Clear,
    Visible(u64),
    Edit(u64),
    Remove(u64),
    MaKind(u64, MaKind),
    MacdVariant(u64, MacdVariant),
    BbMult(u64, isize),
    BbReset(u64),
    MacdParam(u64, char, isize),
    Step(u64, isize),
    Reset(u64),
    ToggleSessionVwap,
    ToggleVwapEnvelope,
    SetVwapAnchor(VwapAnchor),
    ToggleVolumeProfile,
    ToggleMacdV,
}

/// Paints a session-aware line series that breaks cleanly whenever `session_keys[i]` changes.
/// When `dashed` is `true`, alternates short painted segments and gaps.
#[allow(clippy::too_many_arguments)]
fn paint_session_series_line(
    window: &mut Window,
    values: &[Option<f64>],
    session_keys: &[Option<i64>],
    plot_left: f32,
    slot_w: f32,
    y_min: f32,
    y_max: f32,
    width: f32,
    color: Rgba,
    dashed: bool,
    val_to_y: impl Fn(f64) -> f32,
) {
    let mut prev_pt: Option<Point<Pixels>> = None;
    let mut prev_key: Option<i64> = None;
    let mut builder = PathBuilder::stroke(px(width));
    let mut has_segments = false;
    let mut in_run = false;

    for (i, val) in values.iter().enumerate() {
        let key = session_keys.get(i).copied().flatten();
        let session_reset = prev_key.is_some() && key != prev_key;
        match val {
            Some(v) if v.is_finite() => {
                let x = plot_left + (i as f32 + 0.5) * slot_w;
                let y = val_to_y(*v).clamp(y_min, y_max);
                let pt = point(px(x), px(y));
                if dashed {
                    if !session_reset && i % 2 == 0 {
                        if let Some(prev) = prev_pt {
                            let mut seg = PathBuilder::stroke(px(width));
                            seg.move_to(prev);
                            seg.line_to(pt);
                            if let Ok(path) = seg.build() {
                                window.paint_path(path, color);
                            }
                        }
                    }
                } else if !in_run || session_reset {
                    builder.move_to(pt);
                    in_run = true;
                } else {
                    builder.line_to(pt);
                    has_segments = true;
                }
                prev_pt = Some(pt);
                prev_key = key;
            }
            _ => {
                in_run = false;
                prev_pt = None;
                prev_key = key;
            }
        }
    }

    if !dashed && has_segments {
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

/// Paints a translucent horizontal Volume/TPO profile anchored to the right edge of the plot.
#[allow(clippy::too_many_arguments)]
fn paint_volume_profile(
    window: &mut Window,
    cx: &mut App,
    profile: &VolumeProfile,
    plot_left: f32,
    plot_top: f32,
    plot_width: f32,
    price_bottom: f32,
    price_to_y: impl Fn(f64) -> f32,
) {
    if profile.bins.is_empty() || profile.max_bin_weight <= 0.0 || plot_width < 2.0 {
        return;
    }
    let profile_right = plot_left + plot_width;
    let max_bar_w = (plot_width * 0.18).clamp(40.0, 140.0).min(plot_width);

    for (i, bin) in profile.bins.iter().enumerate() {
        let y_top = price_to_y(bin.high).clamp(plot_top, price_bottom);
        let y_bot = price_to_y(bin.low).clamp(plot_top, price_bottom);
        let h = (y_bot - y_top - 1.0).max(1.5);
        if y_top >= price_bottom || y_bot <= plot_top {
            continue;
        }
        let frac = (bin.weight / profile.max_bin_weight).clamp(0.0, 1.0) as f32;
        let w = (frac * max_bar_w).clamp(1.0, plot_width);
        let bar_color = if i == profile.poc_idx {
            with_alpha(WARN_FG, 0.42)
        } else if bin.in_value_area {
            with_alpha(ACCENT, 0.28)
        } else {
            with_alpha(NEUTRAL_FG, 0.14)
        };
        window.paint_quad(fill(
            Bounds::new(point(px(profile_right - w), px(y_top)), size(px(w), px(h))),
            bar_color,
        ));
    }

    // Paint POC, VAH, VAL reference lines across the profile region.
    let draw_ref_line = |window: &mut Window,
                         cx: &mut App,
                         price: f64,
                         color: Rgba,
                         thickness: f32,
                         label: &'static str| {
        let y = price_to_y(price);
        if y < plot_top || y > price_bottom {
            return;
        }
        let x0 = (profile_right - max_bar_w - 24.0).max(plot_left);
        window.paint_quad(fill(
            Bounds::new(point(px(x0), px(y)), size(px(profile_right - x0), px(thickness))),
            color,
        ));
        let text = SharedString::from(label);
        let run = TextRun {
            len: text.len(),
            font: font("sans-serif"),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window
            .text_system()
            .shape_line(text, px(8.5), &[run], None);
        let _ = shaped.paint(
            point(px(x0 + 2.0), px((y - 11.0).max(plot_top))),
            px(32.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    };

    draw_ref_line(window, cx, profile.vah, with_alpha(ACCENT, 0.65), 1.0, "VAH");
    draw_ref_line(window, cx, profile.val, with_alpha(ACCENT, 0.65), 1.0, "VAL");
    draw_ref_line(window, cx, profile.poc, WARN_FG, 1.5, "POC");

    // Mode badge in the top-right corner inside plot bounds.
    let badge = SharedString::from(profile.mode.label());
    let run = TextRun {
        len: badge.len(),
        font: font("sans-serif"),
        color: MUTED.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(badge, px(9.0), &[run], None);
    let badge_w = f32::from(shaped.width);
    let _ = shaped.paint(
        point(px((profile_right - badge_w - 6.0).max(plot_left)), px(plot_top + 4.0)),
        px(badge_w + 4.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Paints a smooth line series on the canvas using `PathBuilder::stroke`,
/// skipping `None` / non-finite gaps without panicking.
// Plot-geometry scalars (plot bounds, slot width, color) are all distinct
// paint inputs; a params struct would not simplify the call sites.
#[allow(clippy::too_many_arguments)]
fn paint_series_line(
    window: &mut Window,
    values: &[Option<f64>],
    plot_left: f32,
    slot_w: f32,
    y_min: f32,
    y_max: f32,
    width: f32,
    color: Rgba,
    val_to_y: impl Fn(f64) -> f32,
) {
    let mut builder = PathBuilder::stroke(px(width));
    let mut has_segments = false;
    let mut in_run = false;

    for (i, val) in values.iter().enumerate() {
        match val {
            Some(v) if v.is_finite() => {
                let x = plot_left + (i as f32 + 0.5) * slot_w;
                let y = val_to_y(*v).clamp(y_min, y_max);
                let pt = point(px(x), px(y));
                if !in_run {
                    builder.move_to(pt);
                    in_run = true;
                } else {
                    builder.line_to(pt);
                    has_segments = true;
                }
            }
            _ => {
                in_run = false;
            }
        }
    }

    if has_segments {
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

pub fn timeframe_label(tf: Timeframe) -> &'static str {
    match tf {
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
    }
}

// --------------------------------------------------------------- viewport ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartViewport {
    pub visible_count: usize,
    pub offset_from_end: usize,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            visible_count: DEFAULT_VISIBLE_BARS,
            offset_from_end: 0,
        }
    }
}

impl ChartViewport {
    pub fn visible_range(&self, total_bars: usize) -> Range<usize> {
        if total_bars == 0 {
            return 0..0;
        }
        let count = self.visible_count.max(1).min(total_bars);
        let max_offset = total_bars.saturating_sub(count);
        let offset = self.offset_from_end.min(max_offset);
        let end = total_bars - offset;
        let start = end.saturating_sub(count);
        start..end
    }

    pub fn clamp(&mut self, total_bars: usize) {
        if total_bars == 0 {
            self.offset_from_end = 0;
            return;
        }
        let max_vis = MAX_VISIBLE_BARS;
        // Keep the requested zoom while a short placeholder dataset is
        // visible. The real bars may arrive asynchronously; visible_range()
        // caps indexing to the available data.
        self.visible_count = self.visible_count.clamp(MIN_VISIBLE_BARS, max_vis);
        let max_offset = total_bars.saturating_sub(self.visible_count);
        self.offset_from_end = self.offset_from_end.min(max_offset);
    }

    pub fn zoom_in(&mut self, total_bars: usize) {
        let next = ((self.visible_count as f64) * 0.78).round() as usize;
        self.visible_count = next.max(MIN_VISIBLE_BARS.min(total_bars.max(1)));
        self.clamp(total_bars);
    }

    pub fn zoom_out(&mut self, total_bars: usize) {
        let next = ((self.visible_count as f64) * 1.28).ceil() as usize;
        self.visible_count = next.min(MAX_VISIBLE_BARS.max(MIN_VISIBLE_BARS));
        self.clamp(total_bars);
    }

    pub fn pan_left(&mut self, bars: usize, total_bars: usize) {
        self.offset_from_end = self.offset_from_end.saturating_add(bars);
        self.clamp(total_bars);
    }

    pub fn pan_right(&mut self, bars: usize, total_bars: usize) {
        self.offset_from_end = self.offset_from_end.saturating_sub(bars);
        self.clamp(total_bars);
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

// ------------------------------------------------------------ price scale ---

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriceScale {
    pub min: f64,
    pub max: f64,
    pub top: f32,
    pub height: f32,
}

impl PriceScale {
    /// Computes a padded price scale for the given visible bars.
    ///
    /// Edge cases:
    /// - Empty slice -> `[0.0, 1.0]`
    /// - Flat range (`max == min`, e.g. single flat bar) -> symmetric padding
    ///   around the price so division by zero never occurs.
    #[cfg(test)]
    pub fn from_bars(bars: &[Bar], top: f32, height: f32) -> Self {
        Self::from_bars_with_levels(bars, &[], top, height)
    }

    /// Computes a padded price scale for visible bars plus optional overlay
    /// levels (expanded only when within a reasonable margin so candles remain
    /// legible).
    pub fn from_bars_with_levels(
        bars: &[Bar],
        extra_levels: &[f64],
        top: f32,
        height: f32,
    ) -> Self {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for b in bars {
            if b.low.is_finite() {
                lo = lo.min(b.low);
            }
            if b.high.is_finite() {
                hi = hi.max(b.high);
            }
        }
        if !lo.is_finite() || !hi.is_finite() {
            return Self {
                min: 0.0,
                max: 1.0,
                top,
                height: height.max(0.0),
            };
        }
        let bar_span = (hi - lo).max(hi.abs() * 0.002).max(1.0);
        let max_expand = bar_span * 1.25;
        let base_lo = lo;
        let base_hi = hi;
        for &lvl in extra_levels {
            if lvl.is_finite() && lvl >= base_lo - max_expand && lvl <= base_hi + max_expand {
                lo = lo.min(lvl);
                hi = hi.max(lvl);
            }
        }
        let span = hi - lo;
        if span <= f64::EPSILON * hi.abs().max(1.0) {
            let pad = (hi.abs() * 0.005).max(0.5);
            return Self {
                min: lo - pad,
                max: hi + pad,
                top,
                height: height.max(0.0),
            };
        }
        let pad = span * 0.06;
        Self {
            min: lo - pad,
            max: hi + pad,
            top,
            height: height.max(0.0),
        }
    }

    pub fn price_to_y(&self, price: f64) -> f32 {
        let span = self.max - self.min;
        if span <= 0.0 || !span.is_finite() || self.height <= 0.0 {
            return self.top + self.height * 0.5;
        }
        let frac = ((self.max - price) / span).clamp(-0.5, 1.5);
        self.top + (frac as f32) * self.height
    }

    pub fn y_to_price(&self, y: f32) -> f64 {
        if self.height <= 0.0 {
            return (self.min + self.max) * 0.5;
        }
        let frac = ((y - self.top) / self.height) as f64;
        self.max - frac * (self.max - self.min)
    }

    pub fn ticks(&self, count: usize) -> Vec<f64> {
        if count <= 1 {
            return vec![(self.min + self.max) * 0.5];
        }
        let step = (self.max - self.min) / (count as f64 - 1.0);
        (0..count).map(|i| self.max - step * (i as f64)).collect()
    }
}

/// Maps an x pixel position inside the plot area to a visible bar index `0..visible_len`.
pub fn index_from_x(x: f32, plot_left: f32, plot_width: f32, visible_len: usize) -> Option<usize> {
    if visible_len == 0 || plot_width <= 0.0 {
        return None;
    }
    let rel = x - plot_left;
    if rel < 0.0 || rel > plot_width {
        return None;
    }
    let slot_w = plot_width / visible_len as f32;
    let idx = (rel / slot_w).floor() as isize;
    Some(idx.clamp(0, visible_len as isize - 1) as usize)
}

pub fn slot_center_x(
    visible_idx: usize,
    plot_left: f32,
    plot_width: f32,
    visible_len: usize,
) -> f32 {
    if visible_len == 0 || plot_width <= 0.0 {
        return plot_left;
    }
    let slot_w = plot_width / visible_len as f32;
    plot_left + (visible_idx as f32 + 0.5) * slot_w
}

// ------------------------------------------------------------- formatting ---

pub fn format_price(price: f64) -> String {
    if !price.is_finite() {
        return "—".to_string();
    }
    let abs = price.abs();
    if abs < 2.0 {
        format!("{price:.5}")
    } else if abs < 20.0 {
        format!("{price:.4}")
    } else {
        format!("{price:.2}")
    }
}

pub fn format_volume(vol: f64) -> String {
    if !vol.is_finite() || vol <= 0.0 {
        return "0".to_string();
    }
    if vol >= 1_000_000_000.0 {
        format!("{:.2}B", vol / 1_000_000_000.0)
    } else if vol >= 1_000_000.0 {
        format!("{:.2}M", vol / 1_000_000.0)
    } else if vol >= 1_000.0 {
        format!("{:.1}K", vol / 1_000.0)
    } else {
        format!("{vol:.0}")
    }
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

pub fn format_timestamp(ts: i64, tf: Timeframe) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (_year, month, day) = civil_from_days(days);
    let hour = secs / 3600;
    let min = (secs % 3600) / 60;
    match tf {
        Timeframe::D1 => format!("{month:02}/{day:02}"),
        Timeframe::H1 | Timeframe::H4 | Timeframe::M15 | Timeframe::M5 => {
            format!("{month:02}/{day:02} {hour:02}:{min:02}")
        }
    }
}

fn parse_iso_date_to_epoch(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    Some(days_from_civil(y, m, d) * 86_400 + 8 * 3600)
}

// ------------------------------------------------------- fixture fallback ---

/// Deterministic offline fixture bars built strictly from the active study's
/// `SessionRow` IB and post high/low ranges. Volume is left at `0.0` so the
/// volume sub-panel stays hidden/subtle for synthetic study data.
pub fn fixture_bars_from_study(study: &Study, tf: Timeframe) -> Vec<Bar> {
    let step_secs = match tf {
        Timeframe::M5 => 300,
        Timeframe::M15 => 900,
        Timeframe::H1 => 3_600,
        Timeframe::H4 => 14_400,
        Timeframe::D1 => 86_400,
    };
    let mut bars = Vec::new();
    for (idx, row) in study.sessions.iter().enumerate() {
        if row.outcome == Outcome::Excluded {
            continue;
        }
        let (Some(ib_h), Some(ib_l)) = (row.ib_high, row.ib_low) else {
            continue;
        };
        let width = (ib_h - ib_l).max(0.5);
        let reach = if row.reached_half_ib_ext.unwrap_or(false) {
            width * 0.65
        } else {
            width * 0.25
        };
        let (post_h, post_l) = match (row.post_high, row.post_low) {
            (Some(h), Some(l)) => (h, l),
            _ => match row.outcome {
                Outcome::SingleUp => (ib_h + reach, ib_l + width * 0.2),
                Outcome::SingleDown => (ib_h - width * 0.2, ib_l - reach),
                Outcome::DoubleBreak => (ib_h + reach, ib_l - reach),
                Outcome::NoBreak | Outcome::Excluded => (ib_h - width * 0.1, ib_l + width * 0.1),
            },
        };
        let base_ts =
            parse_iso_date_to_epoch(&row.date).unwrap_or(1_722_470_400 + (idx as i64) * 86_400);
        let ib_mid = (ib_h + ib_l) * 0.5;
        let ib_open = if idx % 2 == 0 {
            ib_l + (ib_h - ib_l) * 0.3
        } else {
            ib_h - (ib_h - ib_l) * 0.3
        };
        let ib_close = if idx % 2 == 0 {
            ib_h - (ib_h - ib_l) * 0.25
        } else {
            ib_l + (ib_h - ib_l) * 0.25
        };
        bars.push(Bar {
            timestamp: base_ts,
            open: ib_open,
            high: ib_h,
            low: ib_l,
            close: ib_close,
            volume: 0.0,
        });
        let post_close = if (post_h - ib_h) >= (ib_l - post_l) {
            post_l + (post_h - post_l) * 0.78
        } else {
            post_l + (post_h - post_l) * 0.22
        };
        bars.push(Bar {
            timestamp: base_ts + step_secs,
            open: ib_close,
            high: post_h.max(ib_close).max(post_close),
            low: post_l.min(ib_close).min(post_close),
            close: post_close,
            volume: 0.0,
        });
        bars.push(Bar {
            timestamp: base_ts + step_secs * 2,
            open: post_close,
            high: post_h.max(ib_mid).max(post_close),
            low: ib_mid.min(post_close),
            close: (post_close + ib_mid) * 0.5,
            volume: 0.0,
        });
    }
    bars
}

// --------------------------------------------------------------- fetching ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSource {
    Fortress,
    Binance,
    Yahoo,
    OfflineFixture,
}

/// Format the clean Manual Chart source badge reflecting real source & volume status.
pub fn source_badge_label(source: DataSource, has_volume: bool) -> &'static str {
    match source {
        DataSource::Fortress if has_volume => "Fortress M5 · Vol",
        DataSource::Fortress => "Fortress M5",
        DataSource::Binance => "Binance M5 · Vol",
        DataSource::Yahoo => "Yahoo",
        DataSource::OfflineFixture => "Offline fixture",
    }
}

impl DataSource {
    pub fn badge_colors(self) -> (Rgba, Rgba) {
        match self {
            DataSource::Fortress | DataSource::Binance => (NEUTRAL_BG, UP_FG),
            DataSource::Yahoo => (SCREENED_BG, SCREENED_FG),
            DataSource::OfflineFixture => (WARN_BG, WARN_FG),
        }
    }
}

fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub enum FetchOutcome {
    Bars {
        bars: Vec<Bar>,
        raw_m5: Option<Vec<Bar>>,
        source: DataSource,
        note: Option<String>,
        is_error: bool,
    },
    Failed {
        message: String,
        rate_limited: bool,
    },
}

/// Runs synchronously on a background thread (never on the UI thread).
pub fn fetch_bars_task(symbol: String, tf: Timeframe, _force_refresh: bool) -> FetchOutcome {
    if is_binance_watchlist_symbol(&symbol) {
        let data_root = default_data_root();
        let path = resolve_binance_parquet_path(&data_root, &symbol);
        if !path.is_file() {
            let start_ms = now_epoch_ms().saturating_sub(BINANCE_INITIAL_LOOKBACK_MS);
            if let Err(err) = sync_binance_to_parquet(
                &data_root,
                &symbol,
                "5m",
                "m5",
                Some(start_ms),
                BINANCE_INITIAL_MAX_PAGES,
                BINANCE_REQUEST_TIMEOUT_MS,
            ) {
                return FetchOutcome::Failed {
                    message: format!("Binance sync failed for {symbol}: {err}"),
                    rate_limited: err.contains("429"),
                };
            }
        }
        return match read_bars_parquet(&path) {
            Ok(raw_m5) if !raw_m5.is_empty() => FetchOutcome::Bars {
                bars: resample_bars(&raw_m5, tf),
                raw_m5: Some(raw_m5),
                source: DataSource::Binance,
                note: None,
                is_error: false,
            },
            Ok(_) => FetchOutcome::Failed {
                message: format!("Binance dataset empty for {symbol}"),
                rate_limited: false,
            },
            Err(err) => FetchOutcome::Failed {
                message: format!("Binance data unavailable: {err}"),
                rate_limited: false,
            },
        };
    }

    let class = infer_asset_class(&symbol);
    let has_fortress = resolve_fortress_parquet_path(&symbol, None)
        .is_some_and(|p| p.is_file());

    if has_fortress || !is_yahoo_allowed(class) {
        match load_fortress_bars(&symbol, StatsWindow::All, None) {
            Ok(raw_m5) => FetchOutcome::Bars {
                bars: resample_bars(&raw_m5, tf),
                raw_m5: Some(raw_m5),
                source: DataSource::Fortress,
                note: None,
                is_error: false,
            },
            Err(err) => FetchOutcome::Failed {
                message: format!("Fortress data unavailable: {err}"),
                rate_limited: false,
            },
        }
    } else {
        match fetch_yahoo_bars(&symbol, tf) {
            Ok(bars) => FetchOutcome::Bars {
                bars,
                raw_m5: None,
                source: DataSource::Yahoo,
                note: None,
                is_error: false,
            },
            Err(err) => {
                let rate_limited = matches!(err, bajang_data::DataError::RateLimited);
                FetchOutcome::Failed {
                    message: format!("Yahoo data unavailable: {err}"),
                    rate_limited,
                }
            }
        }
    }
}

pub const SYNC_BANNER_HOLD_SECS: f32 = 4.0;
pub const SYNC_BANNER_FADE_SECS: f32 = 1.0;
pub const SYNC_BANNER_TOTAL_SECS: f32 = SYNC_BANNER_HOLD_SECS + SYNC_BANNER_FADE_SECS;

/// Visual state for a transient Manual Chart `Sync` status banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncBannerKind {
    Success,
    Error,
}

#[derive(Clone, Debug)]
pub struct SyncBanner {
    pub message: String,
    pub kind: SyncBannerKind,
    pub started_at: Option<std::time::Instant>,
}

/// Opacity curve for a clean Manual Chart `Sync` status banner.
/// Holds at `1.0` for `0.0..=4.0s`, linearly fades `1.0 -> 0.0` over `4.0..=5.0s`,
/// and returns `0.0` after `5.0s`.
pub fn sync_banner_opacity(elapsed_secs: f32) -> f32 {
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return 1.0;
    }
    if elapsed_secs <= SYNC_BANNER_HOLD_SECS {
        1.0
    } else if elapsed_secs < SYNC_BANNER_TOTAL_SECS {
        1.0 - (elapsed_secs - SYNC_BANNER_HOLD_SECS) / SYNC_BANNER_FADE_SECS
    } else {
        0.0
    }
}

/// Format a clean `fortress-updater` result concisely, collapsing "up to date" /
/// zero-new-bar output into `"Up to date · <SYMBOL>"`.
pub fn format_fortress_sync_message(symbol: &str, stdout: &str, stderr: &str) -> String {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    let up_to_date = combined.contains("up to date")
        || combined.contains("up-to-date")
        || combined.contains("0 new bars")
        || combined.contains("0 bars added")
        || combined.contains("no new bars")
        || combined.contains("no new data")
        || combined.contains("already current");
    if up_to_date {
        format!("Up to date · {symbol}")
    } else {
        format!("Synced {symbol}")
    }
}

/// Outcome of a non-blocking Manual Chart `Sync` action.
pub enum SyncOutcome {
    /// Local Fortress/Dukascopy or Binance dataset was synced; caller should reload bars.
    Synced(String),
    /// Symbol is Yahoo-routed; caller should trigger a Yahoo refresh directly.
    RefreshYahoo,
    /// Sync could not complete (missing updater binary, offline error, etc.).
    Failed(String),
}

/// Runs synchronously on a background thread (never on the UI thread).
pub fn sync_symbol_task(symbol: String) -> SyncOutcome {
    if is_binance_watchlist_symbol(&symbol) {
        let data_root = default_data_root();
        let start_ms = now_epoch_ms().saturating_sub(BINANCE_INITIAL_LOOKBACK_MS);
        return match sync_binance_to_parquet(
            &data_root,
            &symbol,
            "5m",
            "m5",
            Some(start_ms),
            BINANCE_SYNC_MAX_PAGES,
            BINANCE_REQUEST_TIMEOUT_MS,
        ) {
            Ok(summary) => {
                let added = summary.total_bars.saturating_sub(summary.existing_bars);
                if summary.fetched_bars == 0 || added == 0 {
                    SyncOutcome::Synced(format!("Up to date · {symbol}"))
                } else {
                    SyncOutcome::Synced(format!("Synced {symbol} (+{added} bars)"))
                }
            }
            Err(err) => SyncOutcome::Failed(err),
        };
    }

    let class = infer_asset_class(&symbol);
    let has_fortress = resolve_fortress_parquet_path(&symbol, None).is_some();
    if !has_fortress && is_yahoo_allowed(class) {
        return SyncOutcome::RefreshYahoo;
    }

    let Some(bin) = resolve_fortress_updater_bin(None) else {
        return SyncOutcome::Failed(
            "fortress-updater binary not found next to BAJANG_DATA_DIR".to_string(),
        );
    };
    let Some(stem) = fortress_asset_stem(&symbol, None) else {
        return SyncOutcome::Failed(format!("No Fortress dataset stem for {symbol}"));
    };

    let output = match std::process::Command::new(&bin)
        .arg("--assets")
        .arg(&stem)
        .output()
    {
        Ok(out) => out,
        Err(err) => return SyncOutcome::Failed(format!("failed to start sync: {err}")),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        SyncOutcome::Synced(format_fortress_sync_message(&symbol, &stdout, &stderr))
    } else {
        let snippet = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .or_else(|| stdout.lines().rev().find(|l| !l.trim().is_empty()))
            .unwrap_or("sync exited with error");
        let truncated: String = snippet.trim().chars().take(120).collect();
        SyncOutcome::Failed(truncated)
    }
}

// ------------------------------------------------------------------ state ---

#[derive(Clone, Copy)]
pub struct PlotGeometry {
    pub origin_x: f32,
    pub origin_y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy)]
pub enum TemplateAction {
    Save,
    Apply(usize),
    Delete(usize),
}

/// Ephemeral crosshair ruler measurement state (never persisted to `DrawingStore`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RulerState {
    pub start: crate::drawings::DrawingPoint,
    pub end: crate::drawings::DrawingPoint,
    /// True while a mouse drag is actively updating `end`.
    pub dragging: bool,
    /// True for Middle-Drag and Alt+Drag so release clears the ruler automatically.
    /// False for the sticky left-rail `Ruler` tool so the measurement stays visible until Esc/Clear/new drag.
    pub ephemeral: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChartStrategyTemplate {
    #[default]
    None,
    InitialBalance,
    VolatilityBreakout,
    GoldBox,
}

impl ChartStrategyTemplate {
    #[cfg(test)]
    pub fn is_allowed_for_symbol(self, _symbol: &str) -> bool {
        true
    }

    pub fn trigger_label(self, ib_bars: usize) -> String {
        match self {
            ChartStrategyTemplate::None => "Templates ▾".to_string(),
            ChartStrategyTemplate::InitialBalance => format!("Template: IB{ib_bars} ▾"),
            ChartStrategyTemplate::VolatilityBreakout => "Template: VB ▾".to_string(),
            ChartStrategyTemplate::GoldBox => "Template: Gold Box ▾".to_string(),
        }
    }

    pub fn ib_default_toggles() -> OverlayToggles {
        OverlayToggles {
            session_box: true,
            ib_levels: true,
            break_markers: true,
            levels: OverlayLevels {
                quad_25: true,
                quad_50: true,
                quad_75: true,
                ext_05: false,
                ext_10: false,
                ext_15: false,
                ext_20: false,
            },
            half_ext: false,
            quadrants: false,
            ext_1x: false,
        }
    }

    pub fn vb_default_toggles() -> OverlayToggles {
        OverlayToggles {
            session_box: true,
            ib_levels: true,
            break_markers: true,
            levels: OverlayLevels::default(),
            half_ext: false,
            quadrants: false,
            ext_1x: false,
        }
    }

    pub fn gold_box_default_toggles() -> OverlayToggles {
        OverlayToggles {
            levels: OverlayLevels {
                quad_25: true,
                quad_50: true,
                quad_75: true,
                ..OverlayLevels::default()
            },
            ..OverlayToggles::default()
        }
    }
}

pub struct ChartState {
    pub raw_m5: Option<Vec<Bar>>,
    pub show_volume: bool,
    pub show_session_demarcators: bool,
    pub show_daily_demarkers: bool,
    pub show_weekly_demarkers: bool,
    pub demarkers_open: bool,
    pub show_session_vwap: bool,
    pub show_vwap_envelope: bool,
    pub vwap_anchor: VwapAnchor,
    pub show_volume_profile: bool,
    pub show_macdv: bool,
    pub show_drawings: bool,
    pub symbol_index: usize,
    pub active_yahoo_symbol: Option<String>,
    pub active_binance_symbol: Option<String>,
    pub custom_yahoo_symbols: Vec<String>,
    pub ticker_search_query: String,
    pub ticker_search_focused: bool,
    pub ticker_search_error: Option<String>,
    pub session_pair: bajang_core::sessions::SessionPair,
    pub timeframe: Timeframe,
    pub bars: Vec<Bar>,
    pub source: DataSource,
    pub loading: bool,
    pub syncing: bool,
    pub sync_banner: Option<SyncBanner>,
    pub sync_banner_timer_gen: u64,
    pub presets: Vec<SymbolPreset>,
    pub status_message: Option<String>,
    pub is_error: bool,
    pub viewport: ChartViewport,
    pub hovered_bar_idx: Option<usize>,
    pub hover_y: Option<f32>,
    pub drag_anchor_x: Option<f32>,
    pub drag_start_offset: usize,
    pub plot_geo: Rc<Cell<Option<PlotGeometry>>>,
    pub drawing_scale: Rc<Cell<Option<PriceScale>>>,
    pub fetch_gen: u64,
    pub overlay_toggles: OverlayToggles,
    pub active_template: ChartStrategyTemplate,
    pub templates_open: bool,
    pub indicators: IndicatorListState,
    pub indicators_open: bool,
    pub ib_bars: usize,
    pub templates: Vec<ChartTemplate>,
    pub drawings: DrawingStore,
    pub drill_context: Option<DrillContext>,
    pub ruler: Option<RulerState>,
    pub ruler_mode: bool,
    /// Revision for bar inputs used by render-time derived data.
    data_revision: u64,
    render_cache: RefCell<ChartRenderCache>,
    stashed_live: Option<(Vec<Bar>, DataSource, Option<String>, bool)>,
}

/// Per-study render cache entry: computed data keyed by study key.
type RenderCacheMap<T> = HashMap<String, Rc<T>>;

#[derive(Default)]
struct ChartRenderCache {
    bars: Option<(u64, Rc<Vec<Bar>>)>,
    raw_m5: Option<(u64, Rc<Vec<Bar>>)>,
    overlays: RenderCacheMap<OverlayComputation>,
    extra: RenderCacheMap<ExtraStudyData>,
    indicators: RenderCacheMap<IndicatorRenderData>,
    stretches: RenderCacheMap<Vec<(i64, Option<f64>)>>,
    breakouts: RenderCacheMap<Vec<crate::overlays::BreakoutSegment>>,
    gold_boxes: Option<(String, Rc<Vec<crate::overlays::GoldBoxWindow>>)>,
    session_vwap: Option<(String, Rc<VwapResult>)>,
    volume_profile: Option<(String, Rc<VolumeProfile>)>,
    macdv: Option<(u64, Rc<MacdVSeries>)>,
}

const MAX_RENDER_CACHE_ENTRIES: usize = 64;

#[derive(Clone, Default)]
struct IndicatorRenderData {
    bands: Vec<(u64, BollingerBands)>,
    macd: Vec<(u64, MacdResult)>,
    series: Vec<(IndicatorInstance, Vec<Option<f64>>)>,
}

fn cached_overlay_computation(
    state: &ChartState,
    tf: Timeframe,
    enabled_studies: &[&Study],
    is_offline: bool,
) -> Rc<OverlayComputation> {
    let study_inputs = enabled_studies
        .iter()
        .map(|study| {
            let fixture_sessions = if is_offline {
                format!("{:?}", study.sessions)
            } else {
                String::new()
            };
            format!(
                "{}:{}:{}:{}:{}:{}:{}:{fixture_sessions}",
                study.study_key,
                study.instrument,
                study.session_name,
                study.timezone,
                study.cutoff_time,
                study.price_digits,
                study.provenance_kind,
            )
        })
        .collect::<Vec<_>>();
    let key = format!(
        "{}:{tf:?}:{}:{is_offline}:{}:{study_inputs:?}",
        state.data_revision,
        state.ib_bars,
        state.raw_m5.as_ref().map_or(0, Vec::len),
    );
    if let Some(value) = state.render_cache.borrow().overlays.get(&key) {
        return Rc::clone(value);
    }
    let raw_m5 = state.raw_m5.as_deref().filter(|bars| !bars.is_empty());
    let source = if studies_allowed_for_tf(tf) {
        raw_m5.unwrap_or(&state.bars)
    } else {
        &state.bars
    };
    let mut combined = OverlayComputation {
        overlays: Vec::new(),
        status_chip: None,
        is_illustrative: false,
    };
    for study in enabled_studies {
        let mut part = compute_overlays(study, tf, source, is_offline, state.ib_bars);
        if raw_m5.is_some() && studies_allowed_for_tf(tf) {
            map_overlay_indices(&mut part.overlays, source, &state.bars);
        }
        combined.overlays.extend(part.overlays);
        combined.status_chip = combined.status_chip.or(part.status_chip);
    }
    combined.overlays.sort_by(|a, b| {
        (a.ib_start_idx, a.session_end_idx, a.study_label).cmp(&(
            b.ib_start_idx,
            b.session_end_idx,
            b.study_label,
        ))
    });
    if !studies_allowed_for_tf(tf) {
        combined.overlays.clear();
    }
    let value = Rc::new(combined);
    let mut cache = state.render_cache.borrow_mut();
    if cache.overlays.len() >= MAX_RENDER_CACHE_ENTRIES {
        cache.overlays.clear();
    }
    cache.overlays.insert(key, Rc::clone(&value));
    value
}

fn cached_bar_vectors(state: &ChartState) -> (Rc<Vec<Bar>>, Rc<Vec<Bar>>) {
    let mut cache = state.render_cache.borrow_mut();
    let bars = match cache.bars.as_ref() {
        Some((revision, bars)) if *revision == state.data_revision => Rc::clone(bars),
        _ => {
            let bars = Rc::new(state.bars.clone());
            cache.bars = Some((state.data_revision, Rc::clone(&bars)));
            bars
        }
    };
    let raw = match state.raw_m5.as_ref() {
        Some(source) => match cache.raw_m5.as_ref() {
            Some((revision, bars)) if *revision == state.data_revision => Rc::clone(bars),
            _ => {
                let bars = Rc::new(source.clone());
                cache.raw_m5 = Some((state.data_revision, Rc::clone(&bars)));
                bars
            }
        },
        None => Rc::clone(&bars),
    };
    (bars, raw)
}

fn cached_extra_data(state: &ChartState, study: ExtraStudy) -> Rc<ExtraStudyData> {
    let key = format!("{}:{study:?}:{}", state.data_revision, state.ib_bars);
    if let Some(data) = state.render_cache.borrow().extra.get(&key) {
        return Rc::clone(data);
    }
    let data = Rc::new(ExtraStudyData::compute_with_ib_bars(
        &state.bars,
        state.ib_bars,
    ));
    let mut cache = state.render_cache.borrow_mut();
    if cache.extra.len() >= MAX_RENDER_CACHE_ENTRIES {
        cache.extra.clear();
    }
    cache.extra.insert(key, Rc::clone(&data));
    data
}

fn cached_indicator_data(state: &ChartState) -> Rc<IndicatorRenderData> {
    let key = format!("{}:{:?}", state.data_revision, state.indicators.items);
    if let Some(value) = state.render_cache.borrow().indicators.get(&key) {
        return Rc::clone(value);
    }
    let ohlcv = to_ohlcv_bars(&state.bars);
    let closes: Vec<f64> = state.bars.iter().map(|bar| bar.close).collect();
    let bands: Vec<(u64, BollingerBands)> = state
        .indicators
        .items
        .iter()
        .filter_map(|inst| match inst.kind {
            IndicatorType::Bollinger {
                period,
                std_mult_tenths,
            } => Some((
                inst.id,
                bollinger(
                    &closes,
                    period.clamp(1, 200),
                    std_mult_tenths.clamp(5, 50) as f64 / 10.0,
                ),
            )),
            _ => None,
        })
        .collect();
    let macd_results: Vec<(u64, MacdResult)> = state
        .indicators
        .items
        .iter()
        .filter_map(|inst| match inst.kind {
            IndicatorType::Macd {
                fast,
                slow,
                signal,
                variant,
            } => Some((
                inst.id,
                macd(
                    &closes,
                    fast.clamp(1, 100),
                    slow.clamp(1, 100),
                    signal.clamp(1, 100),
                    variant,
                ),
            )),
            _ => None,
        })
        .collect();
    let series = state
        .indicators
        .items
        .iter()
        .cloned()
        .map(|inst| {
            let values = match inst.kind {
                IndicatorType::Ma {
                    kind: MaKind::Sma,
                    period,
                } => sma(&closes, period.clamp(1, 200)),
                IndicatorType::Ma {
                    kind: MaKind::Ema,
                    period,
                } => ema(&closes, period.clamp(1, 200)),
                IndicatorType::Vwap => vwap(&ohlcv),
                IndicatorType::Atr { period } => atr(&ohlcv, period.clamp(1, 100)),
                IndicatorType::Rsi { period } => rsi(&closes, period.clamp(1, 100)),
                IndicatorType::Bollinger { .. } => bands
                    .iter()
                    .find(|(id, _)| *id == inst.id)
                    .map(|(_, result)| result.middle.clone())
                    .unwrap_or_default(),
                IndicatorType::Macd { .. } => macd_results
                    .iter()
                    .find(|(id, _)| *id == inst.id)
                    .map(|(_, result)| result.macd.clone())
                    .unwrap_or_default(),
            };
            (inst, values)
        })
        .collect();
    let value = Rc::new(IndicatorRenderData {
        bands,
        macd: macd_results,
        series,
    });
    let mut cache = state.render_cache.borrow_mut();
    if cache.indicators.len() >= MAX_RENDER_CACHE_ENTRIES {
        cache.indicators.clear();
    }
    cache.indicators.insert(key, Rc::clone(&value));
    value
}

fn cached_stretch_values(state: &ChartState, spec: StretchSpec) -> Rc<Vec<(i64, Option<f64>)>> {
    let key = format!(
        "{}:{spec:?}:{}:{}",
        state.data_revision,
        state.raw_m5.is_some(),
        state.raw_m5.as_ref().map_or(0, Vec::len)
    );
    if let Some(value) = state.render_cache.borrow().stretches.get(&key) {
        return Rc::clone(value);
    }
    let values = state.raw_m5.as_deref().map_or_else(Vec::new, |bars| {
        let source = to_ohlcv_bars(bars);
        let days = aggregate_ny_days(&source);
        days.iter()
            .zip(compute_stretch_series(&days, spec))
            .map(|(day, stretch)| (day.day_key, stretch))
            .collect()
    });
    let value = Rc::new(values);
    let mut cache = state.render_cache.borrow_mut();
    if cache.stretches.len() >= MAX_RENDER_CACHE_ENTRIES {
        cache.stretches.clear();
    }
    cache.stretches.insert(key, Rc::clone(&value));
    value
}

fn cached_chart_breakouts(
    state: &ChartState,
    anchor: ReferenceAnchor,
    stretch: StretchSpec,
    pair: bajang_core::sessions::SessionPair,
    filter: BreakoutFilter,
) -> Rc<Vec<crate::overlays::BreakoutSegment>> {
    let key = format!(
        "{}:{anchor:?}:{stretch:?}:{pair:?}:{filter:?}:{}:{}",
        state.data_revision,
        state.raw_m5.is_some(),
        state.raw_m5.as_ref().map_or(0, Vec::len)
    );
    if let Some(value) = state.render_cache.borrow().breakouts.get(&key) {
        return Rc::clone(value);
    }
    let bars = state.raw_m5.as_deref().unwrap_or(&state.bars);
    let source = to_ohlcv_bars(bars);
    let value = Rc::new(compute_chart_breakouts(
        &source, anchor, stretch, pair, filter,
    ));
    let mut cache = state.render_cache.borrow_mut();
    if cache.breakouts.len() >= MAX_RENDER_CACHE_ENTRIES {
        cache.breakouts.clear();
    }
    cache.breakouts.insert(key, Rc::clone(&value));
    value
}

fn cached_gold_box_windows(
    state: &ChartState,
    tf: Timeframe,
) -> Rc<Vec<crate::overlays::GoldBoxWindow>> {
    let key = format!("{}:{}:{tf:?}", state.data_revision, state.active_symbol());
    if let Some((cached_key, value)) = state.render_cache.borrow().gold_boxes.as_ref() {
        if cached_key == &key {
            return Rc::clone(value);
        }
    }
    let value = Rc::new(compute_gold_box_windows(&state.bars));
    state.render_cache.borrow_mut().gold_boxes = Some((key, Rc::clone(&value)));
    value
}

fn cached_session_vwap(state: &ChartState) -> Rc<VwapResult> {
    let ticker = state.active_symbol();
    let key = format!("{}:{:?}:{ticker}", state.data_revision, state.vwap_anchor);
    if let Some((cached_key, value)) = state.render_cache.borrow().session_vwap.as_ref() {
        if cached_key == &key {
            return Rc::clone(value);
        }
    }
    let ohlcv = to_ohlcv_bars(&state.bars);
    let value = Rc::new(compute_session_vwap(&ohlcv, state.vwap_anchor, ticker));
    state.render_cache.borrow_mut().session_vwap = Some((key, Rc::clone(&value)));
    value
}

fn cached_volume_profile(state: &ChartState, range: &Range<usize>) -> Option<Rc<VolumeProfile>> {
    let key = format!("{}:{}:{}", state.data_revision, range.start, range.end);
    if let Some((cached_key, value)) = state.render_cache.borrow().volume_profile.as_ref() {
        if cached_key == &key {
            return Some(Rc::clone(value));
        }
    }
    let slice = state.bars.get(range.clone())?;
    let ohlcv = to_ohlcv_bars(slice);
    let profile = Rc::new(compute_volume_profile(&ohlcv, 28)?);
    state.render_cache.borrow_mut().volume_profile = Some((key, Rc::clone(&profile)));
    Some(profile)
}

fn cached_macdv(state: &ChartState) -> Rc<MacdVSeries> {
    let key = state.data_revision;
    if let Some((cached_key, value)) = &state.render_cache.borrow().macdv {
        if *cached_key == key {
            return Rc::clone(value);
        }
    }
    let ohlcv = to_ohlcv_bars(&state.bars);
    let series = Rc::new(compute_macdv(&ohlcv, MacdVConfig::default()));
    state.render_cache.borrow_mut().macdv = Some((key, Rc::clone(&series)));
    series
}

impl ChartState {
    /// Drop cached M5 bars before starting a new symbol fetch.
    pub fn clear_raw_m5(&mut self) {
        self.raw_m5 = None;
        self.data_revision = self.data_revision.wrapping_add(1);
    }

    pub fn switch_timeframe(&mut self, tf: Timeframe) -> bool {
        if self.timeframe == tf {
            return false;
        }
        let key = DrawingStore::key(self.active_symbol());
        if let Some(drawings) = self.drawings.by_key.get_mut(&key) {
            drawings.pending = None;
            drawings.measured = None;
            drawings.selected = None;
        }
        if let Some(ref ctx) = self.drill_context {
            if !ctx.matches_chart(self.active_symbol(), tf) {
                self.drill_context = None;
            }
        }
        self.timeframe = tf;
        self.viewport.reset();
        self.hovered_bar_idx = None;
        self.clear_ruler();
        self.resample_cached(tf)
    }

    /// Clear any active ephemeral HTF drill-down context.
    pub fn clear_drill_context(&mut self) {
        self.drill_context = None;
    }

    /// Begin a crosshair ruler measurement without mutating `DrawingStore`.
    pub fn start_ruler(&mut self, point: crate::drawings::DrawingPoint, ephemeral: bool) {
        if !point.price.is_finite() {
            return;
        }
        self.ruler = Some(RulerState {
            start: point,
            end: point,
            dragging: true,
            ephemeral,
        });
    }

    /// Update the active ruler endpoint while dragging.
    pub fn update_ruler(&mut self, point: crate::drawings::DrawingPoint) {
        if !point.price.is_finite() {
            return;
        }
        if let Some(ref mut ruler) = self.ruler {
            if ruler.dragging {
                ruler.end = point;
            }
        }
    }

    /// Finish the current ruler drag. Ephemeral triggers (middle-drag / Alt+drag)
    /// clear immediately on release; the sticky `Ruler` tool keeps the overlay visible.
    pub fn finish_ruler_drag(&mut self) -> bool {
        let Some(ref mut ruler) = self.ruler else {
            return false;
        };
        if !ruler.dragging {
            return false;
        }
        if ruler.ephemeral {
            self.ruler = None;
        } else {
            ruler.dragging = false;
        }
        true
    }

    /// Clear any active ephemeral ruler overlay without touching saved drawings.
    pub fn clear_ruler(&mut self) {
        self.ruler = None;
    }

    /// Cancel an active ruler overlay and exit `Ruler` mode back to `Pointer`.
    /// Returns `true` if any visible ruler state or active tool changed.
    pub fn cancel_ruler(&mut self) -> bool {
        let cleared_ruler = self.ruler.take().is_some();
        let exited_mode = std::mem::take(&mut self.ruler_mode);
        cleared_ruler || exited_mode
    }

    /// Put the Manual Chart into price-only Clean mode, or restore saved drawings if already hidden.
    ///
    /// Returns `true` when entering clean mode (so the caller can also clear strategy overlays)
    /// and `false` when restoring `show_drawings = true`.
    pub fn clean_chart(&mut self) -> bool {
        self.clear_ruler();
        self.ruler_mode = false;
        if !self.show_drawings {
            self.show_drawings = true;
            return false;
        }
        self.show_volume = false;
        self.show_session_demarcators = false;
        self.show_daily_demarkers = false;
        self.show_weekly_demarkers = false;
        self.demarkers_open = false;
        self.show_session_vwap = false;
        self.show_vwap_envelope = false;
        self.show_volume_profile = false;
        self.show_macdv = false;
        self.indicators.clear_all();
        self.indicators_open = false;
        self.active_template = ChartStrategyTemplate::None;
        self.templates_open = false;
        self.overlay_toggles = OverlayToggles::default();
        self.clear_drill_context();
        let active_key = DrawingStore::key(self.active_symbol());
        if let Some(d) = self.drawings.by_key.get_mut(&active_key) {
            d.tool = DrawingTool::None;
            d.selected = None;
            d.pending = None;
            d.measured = None;
        }
        self.show_drawings = false;
        true
    }

    /// Select a drawing tool on the active symbol, re-enabling drawing visibility for drawing tools.
    /// Selecting `DrawingTool::Measure` activates the strictly ephemeral `ruler_mode` without
    /// touching `DrawingStore` or undo/redo stacks.
    pub fn select_drawing_tool(&mut self, tool: DrawingTool) {
        if tool == DrawingTool::Measure {
            self.ruler_mode = true;
            return;
        }
        self.ruler_mode = false;
        self.clear_ruler();
        if !matches!(tool, DrawingTool::None | DrawingTool::Drill) {
            self.show_drawings = true;
        }
        let key = DrawingStore::key(self.active_symbol());
        let state = self.drawings.by_key.entry(key).or_default();
        state.tool = tool;
        state.pending = None;
        state.measured = None;
        if tool != DrawingTool::None {
            state.selected = None;
        }
    }

    /// Begin drilling into the candle at `bar_index` on `target_tf` (usually `M5`).
    /// Returns `true` if bars were immediately resampled from cached M5 data,
    /// or `false` if the caller needs to trigger a fetch (or if the drill was a no-op).
    pub fn start_drill(&mut self, bar_index: usize, target_tf: Timeframe) -> bool {
        if !can_drill_from(self.timeframe) {
            return false;
        }
        let Some(&bar) = self.bars.get(bar_index) else {
            return false;
        };
        let symbol = self.active_symbol().to_string();
        let Some(ctx) = DrillContext::from_bar(
            symbol.clone(),
            self.timeframe,
            bar,
            self.viewport.visible_count,
            self.viewport.offset_from_end,
        ) else {
            return false;
        };
        if !ctx.matches_chart(&symbol, target_tf) {
            return false;
        }
        self.drill_context = Some(ctx);
        // When dropping onto the lowest TF, return cursor to pointer mode so the
        // user isn't left holding a disabled Drill tool.
        if target_tf == Timeframe::M5 {
            let key = DrawingStore::key(&symbol);
            if let Some(d) = self.drawings.by_key.get_mut(&key) {
                if d.tool == DrawingTool::Drill {
                    d.tool = DrawingTool::None;
                }
            }
        }
        let resampled = self.switch_timeframe(target_tf);
        if resampled {
            self.frame_drill_viewport();
        }
        resampled
    }

    /// Frame the viewport so the active drill HTF window sits on the left with
    /// ~1-2x width of follow-through lower-TF bars visible to the right.
    pub fn frame_drill_viewport(&mut self) {
        let Some(ref ctx) = self.drill_context else {
            return;
        };
        if !ctx.matches_chart(self.active_symbol(), self.timeframe) {
            return;
        }
        let (vis, offset) = frame_viewport_for_drill(
            &self.bars,
            ctx.source_open_ts,
            ctx.source_close_ts,
            self.timeframe,
            MIN_VISIBLE_BARS,
            MAX_VISIBLE_BARS,
        );
        self.viewport.visible_count = vis;
        self.viewport.offset_from_end = offset;
        self.viewport.clamp(self.bars.len());
    }

    /// Return to the drill's `source_tf` and restore the saved zoom/scroll viewport.
    /// Returns `None` if no drill context is active, `Some(true)` if resampled
    /// from cache immediately, or `Some(false)` if the caller should fetch.
    pub fn back_from_drill(&mut self) -> Option<bool> {
        let ctx = self.drill_context.take()?;
        let resampled = self.switch_timeframe(ctx.source_tf);
        self.viewport.visible_count = ctx.prev_visible_count;
        self.viewport.offset_from_end = ctx.prev_offset_from_end;
        self.viewport.clamp(self.bars.len());
        Some(resampled)
    }

    /// Pin the active drill candle's High and Low as permanent horizontal lines
    /// inside `DrawingStore`. Returns `true` when newly pinned.
    pub fn pin_drill_hl(&mut self) -> bool {
        let Some(ctx) = self.drill_context.as_mut() else {
            return false;
        };
        let symbol = ctx.symbol.clone();
        let before = self.drawings.active(&symbol).items;
        let pinned = pin_hl_to_store(&mut self.drawings, ctx);
        if pinned && self.drawings.active(&symbol).items != before {
            self.drawings.record_undo_snapshot(&symbol, before);
        }
        pinned
    }

    /// Toggle subtle vertical boundary demarkers for surrounding HTF candles
    /// while in drill-down view. Returns `true` if a drill context is active.
    pub fn toggle_drill_demarkers(&mut self) -> bool {
        let Some(ctx) = self.drill_context.as_mut() else {
            return false;
        };
        ctx.show_demarkers = !ctx.show_demarkers;
        true
    }

    pub fn resample_cached(&mut self, tf: Timeframe) -> bool {
        let Some(raw) = self.raw_m5.as_ref() else {
            return false;
        };
        self.fetch_gen = self.fetch_gen.wrapping_add(1);
        self.loading = false;
        self.bars = resample_bars(raw, tf);
        self.data_revision = self.data_revision.wrapping_add(1);
        self.viewport.reset();
        self.viewport.clamp(self.bars.len());
        self.hovered_bar_idx = None;
        true
    }

    pub fn new(initial_study: &Study) -> Self {
        let presets = symbol_presets();
        let default_symbol_idx = presets
            .iter()
            .position(|p| p.ticker == "XAUUSD")
            .unwrap_or(0);
        let tf = Timeframe::M5;
        let (bars, source, status_message, is_error) = (
            fixture_bars_from_study(initial_study, tf),
            DataSource::OfflineFixture,
            Some("Loading Fortress M5 · local…".to_string()),
            false,
        );

        let mut viewport = ChartViewport::default();
        viewport.clamp(bars.len());

        Self {
            raw_m5: None,
            show_volume: false,
            show_session_demarcators: false,
            show_daily_demarkers: false,
            show_weekly_demarkers: false,
            demarkers_open: false,
            show_session_vwap: false,
            show_vwap_envelope: false,
            vwap_anchor: VwapAnchor::Auto,
            show_volume_profile: false,
            show_macdv: false,
            show_drawings: true,
            symbol_index: default_symbol_idx,
            active_yahoo_symbol: None,
            active_binance_symbol: None,
            custom_yahoo_symbols: Vec::new(),
            ticker_search_query: String::new(),
            ticker_search_focused: false,
            ticker_search_error: None,
            session_pair: bajang_core::sessions::default_session_pair_for_symbol("XAUUSD"),
            timeframe: tf,
            bars,
            source,
            loading: false,
            syncing: false,
            sync_banner: None,
            sync_banner_timer_gen: 0,
            presets,
            status_message,
            is_error,
            viewport,
            hovered_bar_idx: None,
            hover_y: None,
            drag_anchor_x: None,
            drag_start_offset: 0,
            plot_geo: Rc::new(Cell::new(None)),
            drawing_scale: Rc::new(Cell::new(None)),
            fetch_gen: 0,
            overlay_toggles: OverlayToggles::default(),
            active_template: ChartStrategyTemplate::None,
            templates_open: false,
            indicators: IndicatorListState::default(),
            indicators_open: false,
            ib_bars: DEFAULT_IB_BARS,
            templates: Vec::new(),
            drawings: DrawingStore::default(),
            drill_context: None,
            ruler: None,
            ruler_mode: false,
            data_revision: 0,
            render_cache: RefCell::default(),
            stashed_live: None,
        }
    }

    pub fn active_symbol(&self) -> &str {
        if let Some(sym) = self.active_binance_symbol.as_deref() {
            return sym;
        }
        if let Some(sym) = self.active_yahoo_symbol.as_deref() {
            return sym;
        }
        self.presets
            .get(self.symbol_index)
            .or_else(|| self.presets.first())
            .map(|p| p.ticker.as_str())
            .unwrap_or("XAUUSD")
    }

    pub fn refresh_presets(&mut self) {
        let current = self.presets
            .get(self.symbol_index)
            .map(|p| p.ticker.clone())
            .unwrap_or_else(|| "XAUUSD".to_string());
        self.presets = symbol_presets();
        self.symbol_index = self
            .presets
            .iter()
            .position(|p| p.ticker.eq_ignore_ascii_case(&current))
            .unwrap_or(0);
    }

    pub fn on_study_changed(&mut self, study: &Study) {
        if study.provenance_kind == "illustrative" {
            if self.source != DataSource::OfflineFixture && self.stashed_live.is_none() {
                self.stashed_live = Some((
                    self.bars.clone(),
                    self.source,
                    self.status_message.clone(),
                    self.is_error,
                ));
            }
            self.bars = fixture_bars_from_study(study, self.timeframe);
            self.data_revision = self.data_revision.wrapping_add(1);
            self.source = DataSource::OfflineFixture;
            self.status_message = Some(
                "Illustrative fixture — June study levels (no live Yahoo session today)."
                    .to_string(),
            );
            self.is_error = false;
            self.viewport.reset();
            self.viewport.clamp(self.bars.len());
            self.hovered_bar_idx = None;
        } else if let Some((live_bars, live_src, live_msg, live_err)) = self.stashed_live.take() {
            self.bars = live_bars;
            self.data_revision = self.data_revision.wrapping_add(1);
            self.source = live_src;
            self.status_message = live_msg;
            self.is_error = live_err;
            self.viewport.reset();
            self.viewport.clamp(self.bars.len());
            self.hovered_bar_idx = None;
        } else if self.source == DataSource::OfflineFixture {
            self.bars = fixture_bars_from_study(study, self.timeframe);
            self.data_revision = self.data_revision.wrapping_add(1);
            self.viewport.reset();
            self.viewport.clamp(self.bars.len());
            self.hovered_bar_idx = None;
        }
    }

    pub fn begin_fetch(&mut self) -> (u64, String, Timeframe) {
        self.fetch_gen = self.fetch_gen.wrapping_add(1);
        self.loading = true;
        self.is_error = false;
        let symbol = self.active_symbol().to_string();
        let tf = self.timeframe;
        self.status_message = if self.active_binance_symbol.is_some()
            && !resolve_binance_parquet_path(&default_data_root(), &symbol).is_file()
        {
            Some(format!("Syncing {symbol} from Binance…"))
        } else {
            Some(format!("Loading {symbol} · {}…", timeframe_label(tf)))
        };
        (self.fetch_gen, symbol, tf)
    }

    pub fn apply_fetch_outcome(&mut self, gen: u64, outcome: FetchOutcome, active_study: &Study) {
        if gen != self.fetch_gen {
            return;
        }
        self.loading = false;
        let is_illustrative = active_study.provenance_kind == "illustrative";
        match outcome {
            FetchOutcome::Bars {
                bars,
                raw_m5,
                source,
                note,
                is_error,
            } => {
                if is_illustrative {
                    self.stashed_live = Some((bars, source, note, is_error));
                } else {
                    self.raw_m5 = raw_m5;
                    self.bars = bars;
                    self.data_revision = self.data_revision.wrapping_add(1);
                    self.source = source;
                    self.status_message = note;
                    self.is_error = is_error;
                    self.hovered_bar_idx = None;
                    if self
                        .drill_context
                        .as_ref()
                        .is_some_and(|d| d.matches_chart(self.active_symbol(), self.timeframe))
                    {
                        self.frame_drill_viewport();
                    } else {
                        self.viewport.clamp(self.bars.len());
                    }
                }
            }
            FetchOutcome::Failed {
                message,
                rate_limited,
            } => {
                self.raw_m5 = None;
                self.data_revision = self.data_revision.wrapping_add(1);
                if is_illustrative {
                    return;
                }
                self.bars = fixture_bars_from_study(active_study, self.timeframe);
                self.data_revision = self.data_revision.wrapping_add(1);
                self.source = DataSource::OfflineFixture;
                self.hovered_bar_idx = None;
                self.viewport.reset();
                self.viewport.clamp(self.bars.len());
                self.is_error = true;
                self.sync_banner = None;
                let prefix = if rate_limited {
                    "Rate limited"
                } else {
                    "Fetch failed"
                };
                let src_label = if self.active_binance_symbol.is_some() {
                    "Binance"
                } else if self.active_yahoo_symbol.is_some() {
                    "Yahoo"
                } else {
                    "Fortress"
                };
                self.status_message = Some(format!(
                    "{src_label} {prefix}: {message} — showing Offline fixture built from {}.",
                    active_study.instrument
                ));
            }
        }
    }
}

// ----------------------------------------------------------------- render ---

struct DrawingTooltip(&'static str);
impl Render for DrawingTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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

struct OwnedTooltip(SharedString);
impl Render for OwnedTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .text_xs()
            .text_color(TEXT)
            .child(self.0.clone())
    }
}

fn drawing_rail_icon(tool: DrawingTool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let mut path = PathBuilder::stroke(px(1.8));
            match tool {
                DrawingTool::None => {
                    path.move_to(point(px(x + 5.), px(y + 3.)));
                    path.line_to(point(px(x + 5.), px(y + 17.)));
                    path.line_to(point(px(x + 8.), px(y + 13.)));
                    path.line_to(point(px(x + 11.), px(y + 18.)));
                    path.line_to(point(px(x + 13.), px(y + 17.)));
                    path.line_to(point(px(x + 10.), px(y + 12.)));
                    path.line_to(point(px(x + 15.), px(y + 12.)));
                    path.line_to(point(px(x + 5.), px(y + 3.)));
                }
                DrawingTool::Drill => {
                    // Outer HTF frame
                    path.move_to(point(px(x + 4.), px(y + 3.)));
                    path.line_to(point(px(x + 16.), px(y + 3.)));
                    path.line_to(point(px(x + 16.), px(y + 10.)));
                    path.move_to(point(px(x + 4.), px(y + 3.)));
                    path.line_to(point(px(x + 4.), px(y + 10.)));
                    // Downward drill arrow
                    path.move_to(point(px(x + 10.), px(y + 7.)));
                    path.line_to(point(px(x + 10.), px(y + 17.)));
                    path.move_to(point(px(x + 6.5), px(y + 13.5)));
                    path.line_to(point(px(x + 10.), px(y + 17.)));
                    path.line_to(point(px(x + 13.5), px(y + 13.5)));
                }
                DrawingTool::Box => {
                    path.move_to(point(px(x + 3.), px(y + 4.)));
                    path.line_to(point(px(x + 17.), px(y + 4.)));
                    path.line_to(point(px(x + 17.), px(y + 16.)));
                    path.line_to(point(px(x + 3.), px(y + 16.)));
                    path.close();
                }
                DrawingTool::Trendline => {
                    path.move_to(point(px(x + 3.), px(y + 16.)));
                    path.line_to(point(px(x + 17.), px(y + 4.)));
                }
                DrawingTool::VLine => {
                    path.move_to(point(px(x + 10.), px(y + 3.)));
                    path.line_to(point(px(x + 10.), px(y + 17.)));
                }
                DrawingTool::HLine => {
                    path.move_to(point(px(x + 3.), px(y + 10.)));
                    path.line_to(point(px(x + 17.), px(y + 10.)));
                }
                DrawingTool::Measure => {
                    path.move_to(point(px(x + 10.), px(y + 3.)));
                    path.line_to(point(px(x + 10.), px(y + 17.)));
                    path.move_to(point(px(x + 7.), px(y + 6.)));
                    path.line_to(point(px(x + 10.), px(y + 3.)));
                    path.line_to(point(px(x + 13.), px(y + 6.)));
                    path.move_to(point(px(x + 7.), px(y + 14.)));
                    path.line_to(point(px(x + 10.), px(y + 17.)));
                    path.line_to(point(px(x + 13.), px(y + 14.)));
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, TEXT);
            }
            if matches!(
                tool,
                DrawingTool::Trendline | DrawingTool::VLine | DrawingTool::HLine
            ) {
                for (dx, dy) in if tool == DrawingTool::Trendline {
                    vec![(3., 16.), (17., 4.)]
                } else {
                    // VLine and HLine both render as a single centered handle.
                    vec![(10., 10.)]
                } {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(x + dx - 1.5), px(y + dy - 1.5)),
                            size(px(3.), px(3.)),
                        ),
                        ACCENT,
                    ));
                }
            }
        },
    )
    .w(px(20.))
    .h(px(20.))
}

fn drawing_action_icon(which: u8, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let mut path = PathBuilder::stroke(px(1.8));
            if which == 0 || which == 1 {
                // Undo (left) and Redo (exact horizontal mirror, right)
                let flip = which == 1;
                let mx = |lx: f32| if flip { 20.0 - lx } else { lx };
                let r = 4.5_f32;
                let cx_arc = 10.0_f32;
                let cy_arc = 10.5_f32;
                // Stem rising to the rounded corner
                path.move_to(point(px(x + mx(14.5)), px(y + 16.0)));
                path.line_to(point(px(x + mx(14.5)), px(y + cy_arc)));
                // Smooth quarter-circle bend toward the horizontal arm
                const ARC_STEPS: usize = 8;
                for i in 1..=ARC_STEPS {
                    let t = (i as f32 / ARC_STEPS as f32) * std::f32::consts::FRAC_PI_2;
                    let lx = cx_arc + r * t.cos();
                    let ly = cy_arc - r * t.sin();
                    path.line_to(point(px(x + mx(lx)), px(y + ly)));
                }
                // Horizontal arm to arrowhead tip
                path.line_to(point(px(x + mx(5.5)), px(y + 6.0)));
                // Crisp open arrowhead
                path.move_to(point(px(x + mx(8.5)), px(y + 3.0)));
                path.line_to(point(px(x + mx(5.5)), px(y + 6.0)));
                path.line_to(point(px(x + mx(8.5)), px(y + 9.0)));
            } else if which == 2 {
                // Delete selected: single crisp ×
                path.move_to(point(px(x + 5.5), px(y + 5.5)));
                path.line_to(point(px(x + 14.5), px(y + 14.5)));
                path.move_to(point(px(x + 14.5), px(y + 5.5)));
                path.line_to(point(px(x + 5.5), px(y + 14.5)));
            } else {
                // Clear all: trash can icon (handle, lid, bin, slats)
                path.move_to(point(px(x + 7.5), px(y + 5.)));
                path.line_to(point(px(x + 7.5), px(y + 3.5)));
                path.line_to(point(px(x + 12.5), px(y + 3.5)));
                path.line_to(point(px(x + 12.5), px(y + 5.)));
                path.move_to(point(px(x + 4.), px(y + 5.5)));
                path.line_to(point(px(x + 16.), px(y + 5.5)));
                path.move_to(point(px(x + 5.5), px(y + 5.5)));
                path.line_to(point(px(x + 6.5), px(y + 16.)));
                path.line_to(point(px(x + 13.5), px(y + 16.)));
                path.line_to(point(px(x + 14.5), px(y + 5.5)));
                path.move_to(point(px(x + 8.5), px(y + 8.5)));
                path.line_to(point(px(x + 8.5), px(y + 13.5)));
                path.move_to(point(px(x + 11.5), px(y + 8.5)));
                path.line_to(point(px(x + 11.5), px(y + 13.5)));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(20.))
    .h(px(20.))
}

#[allow(clippy::too_many_arguments)]
pub fn render_chart_panel<V: 'static>(
    state: &ChartState,
    active_study: &Study,
    enabled_studies: &[&Study],
    active_extra: Option<ExtraStudy>,
    symbol_dropdown_open: bool,
    active_stretch: StretchSpec,
    active_filter: BreakoutFilter,
    volatility_breakout: bool,
    base_anchor: ReferenceAnchor,
    session_pair: bajang_core::sessions::SessionPair,
    cx: &mut Context<V>,
    on_toggle_symbol_dropdown: impl Fn(&mut V, &mut Context<V>) + 'static + Clone,
    on_select_symbol: impl Fn(&mut V, usize, &mut Context<V>) + 'static + Clone,
    on_ticker_action: impl Fn(&mut V, TickerDropdownAction, &mut Context<V>) + 'static + Clone,
    on_select_tf: impl Fn(&mut V, Timeframe, &mut Context<V>) + 'static + Clone,
    on_refresh: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_sync: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_zoom_in: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_zoom_out: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_pan_left: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_pan_right: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_reset: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_clean: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_scroll_zoom: impl Fn(&mut V, f32, &mut Context<V>) + 'static,
    on_pointer_move: impl Fn(&mut V, Point<Pixels>, &mut Context<V>) + 'static,
    on_pointer_down: impl Fn(&mut V, Point<Pixels>, bool, bool, &mut Context<V>) + 'static,
    on_pointer_up: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_middle_down: impl Fn(&mut V, Point<Pixels>, &mut Context<V>) + 'static,
    on_middle_up: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_indicators_panel: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_indicator: impl Fn(&mut V, IndicatorAction, &mut Context<V>) + 'static + Clone,
    on_drawing_tool: impl Fn(&mut V, DrawingTool, &mut Context<V>) + 'static + Clone,
    on_drawing_edit: impl Fn(&mut V, DrawingAction, &mut Context<V>) + 'static + Clone,
    on_delete_selected: impl Fn(&mut V, &mut Context<V>) + 'static + Clone,
    on_drill_action: impl Fn(&mut V, DrillAction, &mut Context<V>) + 'static + Clone,
    on_toggle_volume: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_sessions: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_daily_demarkers: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_weekly_demarkers: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_toggle_demarkers: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_template_action: impl Fn(&mut V, TemplateAction, &mut Context<V>) + 'static + Clone,
    on_dismiss_banner: impl Fn(&mut V, &mut Context<V>) + 'static,
    templates_control: Stateful<Div>,
) -> Div {
    let symbol = state.active_symbol();
    let tf = state.timeframe;
    let (badge_bg, badge_fg) = state.source.badge_colors();
    let has_volume = state
        .raw_m5
        .as_deref()
        .map(bars_have_volume)
        .unwrap_or_else(|| bars_have_volume(&state.bars));
    let badge_label = source_badge_label(state.source, has_volume);

    let is_offline = state.source == DataSource::OfflineFixture;
    // Extra studies (Slice 8b) draw only their own overlays; session studies
    // keep the IB machinery.
    let overlay_comp = match active_extra {
        Some(_) => Rc::new(OverlayComputation {
            overlays: Vec::new(),
            status_chip: None,
            is_illustrative: false,
        }),
        None => cached_overlay_computation(state, tf, enabled_studies, is_offline),
    };
    let extra_data: Option<Rc<ExtraStudyData>> =
        active_extra.map(|study| cached_extra_data(state, study));
    let (overlay_style, mut study_badge_text) = match active_extra {
        Some(es) => {
            let accent = es.accent();
            (
                StudyOverlayStyle {
                    short_name: es.label(),
                    accent,
                    box_fill: with_alpha(accent, 0.12),
                    box_border: with_alpha(accent, 0.45),
                    badge_bg: ROW_ALT,
                    ext_color: accent,
                },
                match es {
                    ExtraStudy::InsideBars => format!(
                        "Inside Bars · {} found",
                        extra_data
                            .as_ref()
                            .map(|d| d.inside_bars.len())
                            .unwrap_or(0)
                    ),
                    ExtraStudy::OutsideDay => extra_data
                        .as_ref()
                        .and_then(|d| d.outside_day)
                        .map(|d| {
                            format!(
                                "Outside Day · {}",
                                if d.is_outside {
                                    "Completed"
                                } else if d.broke_high || d.broke_low {
                                    "Single Break"
                                } else {
                                    "Inside"
                                }
                            )
                        })
                        .unwrap_or_else(|| "Outside Day · Inside".to_string()),
                    ExtraStudy::OpeningCandle => extra_data
                        .as_ref()
                        .and_then(|d| d.opening_candle)
                        .map(|d| {
                            format!(
                                "{} · {}",
                                match d.direction {
                                    CandleDirection::Bullish => "Bullish",
                                    CandleDirection::Bearish => "Bearish",
                                    CandleDirection::Doji => "Doji",
                                },
                                if d.status == bajang_core::gap_fill::StudyStatus::Forming {
                                    "Forming"
                                } else if d.continued == Some(true) {
                                    "Continued"
                                } else if d.continued == Some(false) {
                                    "Failed"
                                } else {
                                    "Completed"
                                }
                            )
                        })
                        .unwrap_or_else(|| "Opening Candle · Forming".to_string()),
                    ExtraStudy::MarketSessions => format!(
                        "Market Sessions · {} boxes",
                        extra_data
                            .as_ref()
                            .map(|d| d.session_boxes.len())
                            .unwrap_or(0)
                    ),
                    ExtraStudy::PowerHour => extra_data
                        .as_ref()
                        .and_then(|d| d.power_hour.as_ref())
                        .and_then(|(days, _)| days.first())
                        .map(|d| {
                            format!(
                                "Power Hour · {}",
                                if d.status == StudyStatus::Forming {
                                    "Forming"
                                } else {
                                    match d.outcome {
                                        PowerHourOutcome::BrokeHigh => "Broke High",
                                        PowerHourOutcome::BrokeLow => "Broke Low",
                                        PowerHourOutcome::BrokeBoth => "Broke Both",
                                        PowerHourOutcome::NoBreak => "No Break",
                                    }
                                }
                            )
                        })
                        .unwrap_or_else(|| "Power Hour · Forming".to_string()),
                    _ => es.label().to_string(),
                },
            )
        }
        None => (
            study_style(active_study),
            format_header_badge(active_study, &overlay_comp, state.ib_bars, format_price),
        ),
    };
    if state.active_template == ChartStrategyTemplate::GoldBox {
        study_badge_text = format!(
            "Gold Box · {GOLD_BOX_START_LABEL}–{GOLD_BOX_END_LABEL} NY+7 · {GOLD_BOX_STOP_PCT:.0}% stop · {GOLD_BOX_EXIT_LABEL} exit"
        );
    } else if volatility_breakout {
        let latest = cached_chart_breakouts(
            state,
            base_anchor,
            active_stretch,
            session_pair,
            active_filter,
        )
        .last()
        .copied();
        study_badge_text = match latest {
            Some(day) => {
                let base = day.base;
                let offset = day.offset;
                let filter_label = match active_filter {
                    BreakoutFilter::None => "",
                    BreakoutFilter::Nr4 => " · NR4",
                    BreakoutFilter::Nr7 => " · NR7",
                    BreakoutFilter::InsideDay => " · Inside",
                    BreakoutFilter::Adx14Above20 => " · ADX>20",
                    BreakoutFilter::Adx14Below20 => " · ADX<20",
                };
                let label = format!("{} VB{}", session_pair.label(), filter_label);
                let k = match active_stretch {
                    StretchSpec::None => None,
                    StretchSpec::WilliamsPriorDayRange { multiple }
                    | StretchSpec::WilderAtr { multiple, .. }
                    | StretchSpec::SheldonKnightThreeDayRange { multiple }
                    | StretchSpec::TobyCrabelTenDayOpenExtreme { multiple } => Some(multiple),
                };
                match k {
                    Some(k) => format!(
                        "{} · {} · {} (k={k})",
                        label,
                        format_price(base),
                        format_price(base + offset)
                    ),
                    None => format!(
                        "{} · {} · {}",
                        label,
                        format_price(base),
                        format_price(base + offset)
                    ),
                }
            }
            None => match active_filter {
                BreakoutFilter::None => "VB · No data".to_string(),
                BreakoutFilter::Nr4 => "VB · NR4 · No data".to_string(),
                BreakoutFilter::Nr7 => "VB · NR7 · No data".to_string(),
                BreakoutFilter::InsideDay => "VB · Inside · No data".to_string(),
                BreakoutFilter::Adx14Above20 => "VB · ADX>20 · No data".to_string(),
                BreakoutFilter::Adx14Below20 => "VB · ADX<20 · No data".to_string(),
            },
        };
    }
    let london_enabled = !volatility_breakout
        && active_extra.is_none()
        && enabled_studies.iter().any(|study| {
            study.study_key.contains("london-open") || study.study_key.contains("ldn-open")
        });
    let new_york_enabled = !volatility_breakout
        && active_extra.is_none()
        && enabled_studies.iter().any(|study| {
            study.study_key.contains("ny-open") || study.study_key.contains("new-york-open")
        });
    let (latest_london, latest_new_york) =
        latest_overlays_by_session(&overlay_comp.overlays, london_enabled, new_york_enabled);
    let overlay_status_chip = overlay_comp.status_chip.clone();
    let ib_color_badge = (if london_enabled && new_york_enabled {
        None
    } else {
        overlay_comp.latest()
    })
    .and_then(|ov| {
        let first = state.bars.get(ov.ib_start_idx)?;
        let last = state.bars.get(ov.ib_end_idx.checked_sub(1)?)?;
        let (label, tint) = if last.close > first.open {
            ("Bullish", rgb(0x22c55e))
        } else if last.close < first.open {
            ("Bearish", rgb(0xef4444))
        } else {
            ("Doji", rgb(0x94a3b8))
        };
        Some((label, tint))
    });
    // Live StudyStatus pill: Gap Fill uses the core study status; session
    // studies derive Forming / In Play / Completed from the latest overlay.
    let mut status_pill: Option<(&'static str, Rgba, Rgba)> = match active_extra {
        Some(ExtraStudy::GapFill) => extra_data
            .as_ref()
            .and_then(|d| d.gap_fill)
            .map(|g| status_meta(g.status)),
        Some(ExtraStudy::OutsideDay) => extra_data
            .as_ref()
            .and_then(|d| d.outside_day)
            .map(|d| status_meta(d.status)),
        Some(ExtraStudy::OpeningCandle) => extra_data
            .as_ref()
            .and_then(|d| d.opening_candle)
            .map(|d| status_meta(d.status)),
        Some(ExtraStudy::PowerHour) => extra_data
            .as_ref()
            .and_then(|d| d.power_hour.as_ref())
            .and_then(|(days, _)| days.first())
            .map(|d| status_meta(d.status)),
        _ => overlay_comp
            .overlays
            .last()
            .and_then(|ov| ib_study_status(ov, &state.bars))
            .map(status_meta),
    };
    if volatility_breakout || (london_enabled && new_york_enabled) {
        status_pill = None;
    }
    let session_outcome = |outcome: Outcome| match outcome {
        Outcome::SingleUp => "Up",
        Outcome::SingleDown => "Down",
        Outcome::DoubleBreak => "Both",
        Outcome::NoBreak => "No break",
        Outcome::Excluded => "Excluded",
    };
    let london_pill = latest_london.map(|overlay| {
        (
            format!(
                "LDN IB{} · H {} · L {} · {}",
                state.ib_bars,
                format_price(overlay.ib_high),
                format_price(overlay.ib_low),
                session_outcome(overlay.outcome)
            ),
            rgb(0x60a5fa),
            "Realized outcome of latest London IB (not a forecast)",
        )
    });
    let new_york_pill = latest_new_york.map(|overlay| {
        (
            format!(
                "NY IB{} · H {} · L {} · {}",
                state.ib_bars,
                format_price(overlay.ib_high),
                format_price(overlay.ib_low),
                session_outcome(overlay.outcome)
            ),
            rgb(0xfbbf24),
            "Realized outcome of latest New York IB (not a forecast)",
        )
    });

    let ind_active_count = state.indicators.items.len()
        + usize::from(state.show_session_vwap)
        + usize::from(state.show_vwap_envelope)
        + usize::from(state.show_volume_profile)
        + usize::from(state.show_macdv);
    let show_session_vwap_for_canvas = state.show_session_vwap;
    let show_vwap_envelope_for_canvas = state.show_vwap_envelope;
    let show_volume_profile_for_canvas = state.show_volume_profile;
    let show_macdv_for_canvas = state.show_macdv;
    let macdv_for_canvas = if show_macdv_for_canvas {
        Some(cached_macdv(state))
    } else {
        None
    };
    let session_vwap_data = if show_session_vwap_for_canvas || show_vwap_envelope_for_canvas {
        Some(cached_session_vwap(state))
    } else {
        None
    };
    let visible_range_for_profile = state.viewport.visible_range(state.bars.len());
    let volume_profile_for_canvas = if show_volume_profile_for_canvas {
        cached_volume_profile(state, &visible_range_for_profile)
    } else {
        None
    };
    let visible_volume_profile_label = volume_profile_for_canvas.as_ref().map(|p| p.mode.label());
    let show_volume_for_canvas = state.show_volume;
    let show_sessions_for_canvas = state.show_session_demarcators && sessions_allowed_for_tf(tf);
    let show_daily_for_canvas = state.show_daily_demarkers && daily_demarkers_allowed_for_tf(tf);
    let show_weekly_for_canvas = state.show_weekly_demarkers && weekly_demarkers_allowed_for_tf(tf);
    let indicator_data = cached_indicator_data(state);
    let indicator_series = &indicator_data.series;

    // Header row: source badge + timeframe selector + zoom/pan + refresh
    let tf_pills = TIMEFRAME_PRESETS.iter().fold(
        div().flex().flex_row().gap_1(),
        |row, &(label, preset_tf)| {
            let active = tf == preset_tf;
            let cb = on_select_tf.clone();
            row.child(
                div()
                    .id(format!("chart-tf-{label}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(active, |el| el.bg(ACCENT).text_color(ACCENT_DARK))
                    .when(!active, |el| {
                        el.bg(ROW_ALT)
                            .border_1()
                            .border_color(BORDER)
                            .text_color(MUTED)
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb(this, preset_tf, cx);
                    })),
            )
        },
    );

    let tool_btn = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_color(TEXT)
            .child(label)
    };

    let on_toggle_indicators_panel = Rc::new(on_toggle_indicators_panel);
    let on_toggle_demarkers = Rc::new(on_toggle_demarkers);

    // Floating Indicators menu anchored to its toolbar button.
    let indicators_menu = state.indicators_open.then(|| {
        let picker = |label: &'static str, action: IndicatorAction, id: &'static str| {
            let cb = on_toggle_indicator.clone();
            div()
                .id(id)
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .whitespace_nowrap()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .text_color(TEXT)
                .hover(|el| el.bg(ROW_ALT))
                .child(label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| cb(this, action, cx)))
        };
        let mut row = div()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .absolute()
            .top_full()
            .right_0()
            .mt_1()
            .min_w(px(220.))
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .rounded_md()
            .shadow_lg()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(MUTED)
                    .child("Session VWAP & Profile"),
            )
            .child({
                let cb = on_toggle_indicator.clone();
                let active = state.show_session_vwap;
                let resolved_anchor = state.vwap_anchor.resolve(state.active_symbol());
                let is_twap = session_vwap_data
                    .as_ref()
                    .is_some_and(|res| res.is_twap_fallback);
                let label = if active && is_twap {
                    format!("✓ TWAP ({} · no vol)", resolved_anchor.label())
                } else if active {
                    format!("✓ Session VWAP ({})", resolved_anchor.label())
                } else {
                    format!("Session VWAP ({})", resolved_anchor.label())
                };
                div()
                    .id("indicator-toggle-session-vwap")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .bg(if active { WARN_BG } else { CARD })
                    .border_1()
                    .border_color(if active { WARN_FG } else { BORDER })
                    .text_color(if active { WARN_FG } else { TEXT })
                    .hover(|el| el.bg(ROW_ALT))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb(this, IndicatorAction::ToggleSessionVwap, cx)
                    }))
            })
            .child({
                let cb = on_toggle_indicator.clone();
                let active = state.show_vwap_envelope;
                let label = if active {
                    "✓ VWAP Envelope (±1σ / ±2σ)"
                } else {
                    "VWAP Envelope (±1σ / ±2σ)"
                };
                div()
                    .id("indicator-toggle-vwap-envelope")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .bg(if active { WARN_BG } else { CARD })
                    .border_1()
                    .border_color(if active { WARN_FG } else { BORDER })
                    .text_color(if active { WARN_FG } else { TEXT })
                    .hover(|el| el.bg(ROW_ALT))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb(this, IndicatorAction::ToggleVwapEnvelope, cx)
                    }))
            })
            .when(state.show_session_vwap || state.show_vwap_envelope, |el| {
                let mut anchor_row = div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .px_1()
                    .py_0p5();
                for anchor in VwapAnchor::ALL {
                    let cb = on_toggle_indicator.clone();
                    let selected = state.vwap_anchor == anchor;
                    anchor_row = anchor_row.child(
                        div()
                            .id(format!("vwap-anchor-{}", anchor.label()))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .bg(if selected { ACCENT } else { CARD })
                            .border_1()
                            .border_color(if selected { ACCENT } else { BORDER })
                            .text_color(if selected { ACCENT_DARK } else { MUTED })
                            .child(anchor.label())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cb(this, IndicatorAction::SetVwapAnchor(anchor), cx)
                            })),
                    );
                }
                el.child(anchor_row)
            })
            .child({
                let cb = on_toggle_indicator.clone();
                let active = state.show_volume_profile;
                let mode_tag = visible_volume_profile_label
                    .map(|lbl| format!(" ({lbl})"))
                    .unwrap_or_default();
                let label = if active {
                    format!("✓ Volume Profile{mode_tag}")
                } else {
                    "Volume Profile".to_string()
                };
                div()
                    .id("indicator-toggle-volume-profile")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .bg(if active { SCREENED_BG } else { CARD })
                    .border_1()
                    .border_color(if active { ACCENT } else { BORDER })
                    .text_color(if active { ACCENT } else { TEXT })
                    .hover(|el| el.bg(ROW_ALT))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb(this, IndicatorAction::ToggleVolumeProfile, cx)
                    }))
            })
            .child(div().mx_2().my_1().h(px(1.)).bg(BORDER))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(MUTED)
                    .child("Moving Averages / Trend"),
            )
            .child(picker("+ MA", IndicatorAction::AddMa, "indicator-add-ma"))
            .child(picker(
                "+ VWAP",
                IndicatorAction::AddVwap,
                "indicator-add-vwap",
            ))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .w_full()
                    .text_xs()
                    .text_color(MUTED)
                    .child("Volatility"),
            )
            .child(picker(
                "+ Bollinger Bands (BB)",
                IndicatorAction::AddBb,
                "indicator-add-bb",
            ))
            .child(picker(
                "+ ATR",
                IndicatorAction::AddAtr,
                "indicator-add-atr",
            ))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .w_full()
                    .text_xs()
                    .text_color(MUTED)
                    .child("Momentum / Oscillators"),
            )
            .child(picker(
                "+ RSI",
                IndicatorAction::AddRsi,
                "indicator-add-rsi",
            ))
            .child(picker(
                "+ MACD (EMA / DEMA / SMA)",
                IndicatorAction::AddMacd,
                "indicator-add-macd",
            ))
            .child({
                let cb = on_toggle_indicator.clone();
                let active = state.show_macdv;
                let label = if active {
                    "✓ MACD-V (7-Stage Lifecycle)"
                } else {
                    "MACD-V (7-Stage Lifecycle)"
                };
                div()
                    .id("indicator-toggle-macdv")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .bg(if active { SCREENED_BG } else { CARD })
                    .border_1()
                    .border_color(if active { ACCENT } else { BORDER })
                    .text_color(if active { ACCENT } else { TEXT })
                    .hover(|el| el.bg(ROW_ALT))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb(this, IndicatorAction::ToggleMacdV, cx)
                    }))
            });
        if !state.indicators.items.is_empty() {
            row = row.child(picker(
                "Clear All",
                IndicatorAction::Clear,
                "indicator-clear-all",
            ));
        }
        let save_cb = on_template_action.clone();
        row = row
            .child(div().mx_2().my_1().h(px(1.)).bg(BORDER))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("Templates"),
            )
            .child(
                div()
                    .id("template-save")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .text_color(ACCENT)
                    .child("+ Save template")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        save_cb(this, TemplateAction::Save, cx)
                    })),
            );
        for (index, template) in state.templates.iter().enumerate() {
            let apply_cb = on_template_action.clone();
            let delete_cb = on_template_action.clone();
            row = row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(CARD)
                    .border_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .id(format!("template-apply-{index}"))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(TEXT)
                            .child(template.name.clone())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                apply_cb(this, TemplateAction::Apply(index), cx)
                            })),
                    )
                    .child(
                        div()
                            .id(format!("template-delete-{index}"))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(MUTED)
                            .child("×")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                delete_cb(this, TemplateAction::Delete(index), cx)
                            })),
                    ),
            );
        }
        let ok_ind_cb = on_toggle_indicators_panel.clone();
        row.child(dropdown_ok_footer(
            "chart-indicators-ok",
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                ok_ind_cb(this, cx);
            }),
        ))
    });

    let controls = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(tool_btn("chart-pan-left", "‹").on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                on_pan_left(this, cx);
            },
        )))
        .child(tool_btn("chart-pan-right", "›").on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                on_pan_right(this, cx);
            },
        )))
        .child(tool_btn("chart-zoom-out", "−").on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                on_zoom_out(this, cx);
            },
        )))
        .child(tool_btn("chart-zoom-in", "+").on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                on_zoom_in(this, cx);
            },
        )))
        .child(tool_btn("chart-reset", "Reset").on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                on_reset(this, cx);
            },
        )))
        .child({
            let is_clean = !state.show_drawings;
            let clean_tip = if is_clean {
                "Clean mode active — click to show saved drawings"
            } else {
                "Hide all indicators, overlays, drill & drawings"
            };
            tool_btn("chart-clean", "Clean")
                .tooltip(move |_, cx| cx.new(|_| DrawingTooltip(clean_tip)).into())
                .when(is_clean, |el| {
                    el.bg(with_alpha(ACCENT, 0.16))
                        .border_color(ACCENT)
                        .text_color(ACCENT)
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    on_clean(this, cx);
                }))
        })
        .child(
            tool_btn("chart-vol", "Vol")
                .when(state.show_volume, |e| e.text_color(ACCENT))
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| on_toggle_volume(this, cx)),
                ),
        )
        .child({
            let demarker_button = tool_btn("chart-sess", "Demarker ▾")
                .whitespace_nowrap()
                .px_3()
                .tooltip(|_, cx| cx.new(|_| DrawingTooltip("Chart demarkers")).into())
                .when(
                    (state.show_session_demarcators && sessions_allowed_for_tf(tf))
                        || (state.show_daily_demarkers && daily_demarkers_allowed_for_tf(tf))
                        || (state.show_weekly_demarkers && weekly_demarkers_allowed_for_tf(tf))
                        || state.demarkers_open,
                    |e| e.text_color(ACCENT),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click({
                    let toggle_demarkers_cb = on_toggle_demarkers.clone();
                    cx.listener(move |this, _: &ClickEvent, _, cx| toggle_demarkers_cb(this, cx))
                });
            let wrapper = div()
                .id("chart-demarkers-wrap")
                .relative()
                .child(demarker_button);
            if state.demarkers_open {
                wrapper.child(
                    deferred(
                        div()
                            .occlude()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
                            )
                        .absolute()
                        .top_full()
                        .left_0()
                        .mt_1()
                        .min_w(px(184.))
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .bg(CARD)
                        .border_1()
                        .border_color(BORDER)
                        .rounded_md()
                        .shadow_lg()
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(MUTED)
                                .child("Demarkers"),
                        )
                        .child(
                            div()
                                .id("demarker-sessions")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .when(sessions_allowed_for_tf(tf), |el| el.cursor_pointer())
                                .text_xs()
                                .text_color(if sessions_allowed_for_tf(tf) {
                                    TEXT
                                } else {
                                    MUTED
                                })
                                .child(format!(
                                    "{} Sessions{}",
                                    if state.show_session_demarcators {
                                        "✓"
                                    } else {
                                        "□"
                                    },
                                    if sessions_allowed_for_tf(tf) {
                                        ""
                                    } else {
                                        " (< 4h only)"
                                    }
                                ))
                                .when(sessions_allowed_for_tf(tf), |el| {
                                    el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        on_toggle_sessions(this, cx)
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .id("demarker-daily")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .when(daily_demarkers_allowed_for_tf(tf), |el| el.cursor_pointer())
                                .text_xs()
                                .text_color(if daily_demarkers_allowed_for_tf(tf) {
                                    TEXT
                                } else {
                                    MUTED
                                })
                                .child(format!(
                                    "{} Daily (NY Close){}",
                                    if state.show_daily_demarkers {
                                        "✓"
                                    } else {
                                        "□"
                                    },
                                    if daily_demarkers_allowed_for_tf(tf) {
                                        ""
                                    } else {
                                        " (intraday / 4h)"
                                    }
                                ))
                                .when(daily_demarkers_allowed_for_tf(tf), |el| {
                                    el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        on_toggle_daily_demarkers(this, cx)
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .id("demarker-weekly")
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .when(weekly_demarkers_allowed_for_tf(tf), |el| {
                                    el.cursor_pointer()
                                })
                                .text_xs()
                                .text_color(if weekly_demarkers_allowed_for_tf(tf) {
                                    TEXT
                                } else {
                                    MUTED
                                })
                                .child(format!(
                                    "{} Weekly{}",
                                    if state.show_weekly_demarkers {
                                        "✓"
                                    } else {
                                        "□"
                                    },
                                    if weekly_demarkers_allowed_for_tf(tf) {
                                        ""
                                    } else {
                                        " (1h / 4h)"
                                    }
                                ))
                                .when(weekly_demarkers_allowed_for_tf(tf), |el| {
                                    el.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        on_toggle_weekly_demarkers(this, cx)
                                    }))
                                }),
                        )
                        .child(dropdown_ok_footer(
                            "chart-demarkers-ok",
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                on_toggle_demarkers(this, cx);
                            }),
                        )),
                    )
                    .with_priority(1),
                )
            } else {
                wrapper
            }
        })
        .child(
            div()
                .id("chart-indicators-wrap")
                .relative()
                .child(
                    div()
                        .id("chart-indicators-btn")
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .border_1()
                        .when(state.indicators_open || ind_active_count > 0, |el| {
                            el.bg(CARD).border_color(ACCENT).text_color(ACCENT)
                        })
                        .when(!state.indicators_open && ind_active_count == 0, |el| {
                            el.bg(ROW_ALT).border_color(BORDER).text_color(TEXT)
                        })
                        .child(if ind_active_count > 0 {
                            format!("Indicators · {ind_active_count} ▾")
                        } else {
                            "Indicators ▾".to_string()
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            on_toggle_indicators_panel(this, cx);
                        })),
                )
                .when_some(indicators_menu, |el, menu| {
                    el.child(deferred(menu).with_priority(1))
                }),
        )
        .child(templates_control)
        .when(
            state.drawings.active(symbol).pending.is_some(),
            |e| e.child(div().text_xs().text_color(ACCENT).child("Click 2nd point…")),
        )
        .child(
            div()
                .id("chart-refresh")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .bg(CARD)
                .border_1()
                .border_color(ACCENT)
                .text_color(ACCENT)
                .child(if state.loading {
                    "Loading…"
                } else {
                    "Refresh"
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    on_refresh(this, cx);
                })),
        )
        .child(
            div()
                .id("chart-sync")
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .bg(if state.syncing { SCREENED_BG } else { CARD })
                .border_1()
                .border_color(if state.syncing { SCREENED_FG } else { BORDER })
                .text_color(if state.syncing { SCREENED_FG } else { TEXT })
                .hover(|s| s.border_color(ACCENT))
                .child(if state.syncing { "Syncing…" } else { "Sync" })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    on_sync(this, cx);
                })),
        );

    let symbol_toggle = on_toggle_symbol_dropdown.clone();
    let symbol_button = div()
        .id("chart-symbol-dropdown")
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .text_color(ACCENT)
        .child(format!("{symbol} ▾"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| symbol_toggle(this, cx)));
    let header = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .min_w_0()
        .flex_wrap()
        .overflow_hidden()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(BORDER)
        .child(symbol_button)
        .child(
            div()
                .px_2()
                .py_0p5()
                .rounded_md()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .bg(badge_bg)
                .text_color(badge_fg)
                .child(badge_label),
        )
        .when(
            state.active_template != ChartStrategyTemplate::None
                && !(london_enabled || new_york_enabled),
            |el| {
            el.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .bg(overlay_style.badge_bg)
                    .border_1()
                    .border_color(overlay_style.box_border)
                    .text_color(overlay_style.accent)
                    .child(study_badge_text),
            )
        })
        .when_some(london_pill, |el, (label, tint, tooltip)| {
            el.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .bg(rgb(0x172b3b))
                    .border_1()
                    .border_color(rgb(0x315675))
                    .text_color(tint)
                    .id("chart-london-ib-pill")
                    .child(label)
                    .tooltip(move |_, cx| cx.new(|_| DrawingTooltip(tooltip)).into()),
            )
        })
        .when_some(new_york_pill, |el, (label, tint, tooltip)| {
            el.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .bg(rgb(0x352a16))
                    .border_1()
                    .border_color(rgb(0x73572a))
                    .text_color(tint)
                    .id("chart-new-york-ib-pill")
                    .child(label)
                    .tooltip(move |_, cx| cx.new(|_| DrawingTooltip(tooltip)).into()),
            )
        })
        .when(!volatility_breakout, |el| {
            el.when_some(ib_color_badge, |el, (label, tint)| {
                el.child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .bg(ROW_ALT)
                        .text_color(tint)
                        .child(format!("{label} IB")),
                )
            })
        })
        .when_some(status_pill, |el, (label, fg, bg)| {
            el.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .bg(bg)
                    .text_color(fg)
                    .child(label),
            )
        })
        .when(!volatility_breakout, |el| {
            el.when_some(overlay_status_chip, |el, chip| {
                el.child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .text_xs()
                        .whitespace_nowrap()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER)
                        .text_color(if overlay_comp.is_illustrative {
                            overlay_style.accent
                        } else {
                            MUTED
                        })
                        .child(chip),
                )
            })
        })
        .child(tf_pills)
        .child(controls);

    // Grouped ticker dropdown: Search / + Symbol input + Fortress M5 + Stocks & ETFs (Yahoo) + Crypto (Binance)
    let symbol_chips = symbol_dropdown_open.then(|| {
        let query = state.ticker_search_query.clone();
        let filtered_fortress = filter_fortress_presets(&state.presets, &query);
        let filtered_yahoo = filter_yahoo_symbols(&state.custom_yahoo_symbols, &query);
        let filtered_binance = filter_binance_symbols(&query);
        let add_row_sym =
            should_show_add_yahoo_row(&query, &state.presets, &state.custom_yahoo_symbols);
        let fortress_header = if state.source == DataSource::Fortress && has_volume {
            "FORTRESS M5 · VOL"
        } else {
            "FORTRESS M5"
        };

        let on_focus = on_ticker_action.clone();
        let search_box = div()
            .id("chart-ticker-search")
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded_sm()
            .cursor_text()
            .bg(ROW_ALT)
            .border_1()
            .border_color(if state.ticker_search_focused {
                ACCENT
            } else {
                BORDER
            })
            .text_xs()
            .text_color(if query.is_empty() { MUTED } else { TEXT })
            .whitespace_nowrap()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    on_focus(this, TickerDropdownAction::FocusSearch, cx);
                }),
            )
            .child(if query.is_empty() {
                if state.ticker_search_focused {
                    "▏ Search or add symbol (e.g. AAPL, ES=F)…".to_string()
                } else {
                    "Search or add symbol (e.g. AAPL, ES=F)…".to_string()
                }
            } else if state.ticker_search_focused {
                format!("{query}▏")
            } else {
                query.clone()
            });

        let error_banner = state.ticker_search_error.as_ref().map(|msg| {
            div()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .text_xs()
                .child(msg.clone())
        });

        let no_matches = filtered_fortress.is_empty()
            && filtered_yahoo.is_empty()
            && filtered_binance.is_empty();
        let on_add = on_ticker_action.clone();
        let has_add_row = add_row_sym.is_some();
        let add_row = add_row_sym.map(|sym| {
            div()
                .id("chart-ticker-add-row")
                .px_2p5()
                .py_1p5()
                .rounded_sm()
                .cursor_pointer()
                .bg(SCREENED_BG)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(SCREENED_FG)
                .hover(|s| s.border_color(ACCENT))
                .child(format!("+ Load \"{sym}\""))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    on_add(this, TickerDropdownAction::SubmitQuery, cx);
                }))
        });

        let mut list = div()
            .id("chart-symbol-scroll-list")
            .flex()
            .flex_col()
            .gap_0()
            .max_h(px(330.))
            .overflow_y_scroll();

        if !filtered_fortress.is_empty() {
            list = list.child(
                div()
                    .px_2p5()
                    .pt_1p5()
                    .pb_0p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child(fortress_header),
            );
            for (idx, preset) in filtered_fortress {
                let active = state.active_yahoo_symbol.is_none()
                    && state.active_binance_symbol.is_none()
                    && idx == state.symbol_index;
                let cb = on_select_symbol.clone();
                list = list.child(
                    div()
                        .id(format!("chart-sym-{idx}"))
                        .px_2p5()
                        .py_1p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_xs()
                        .when(active, |el| {
                            el.bg(ACCENT)
                                .text_color(ACCENT_DARK)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!active, |el| {
                            el.bg(CARD)
                                .text_color(TEXT)
                                .hover(|s| s.bg(ROW_ALT))
                        })
                        .child(format!("{} · {}", preset.ticker, preset.label))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cb(this, idx, cx);
                        })),
                );
            }
        }

        if !filtered_yahoo.is_empty() {
            list = list.child(
                div()
                    .px_2p5()
                    .pt_2()
                    .pb_0p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("STOCKS & ETFs · YAHOO"),
            );
            for (sym, label, is_custom) in filtered_yahoo {
                let active = state.active_binance_symbol.is_none()
                    && state
                        .active_yahoo_symbol
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&sym));
                let cb_select = on_ticker_action.clone();
                let cb_remove = on_ticker_action.clone();
                let sym_sel = sym.clone();
                let sym_rem = sym.clone();
                let sym_id = sym.clone();
                let mut row = div()
                    .id(format!("chart-yahoo-{sym_id}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |el| {
                        el.bg(ACCENT)
                            .text_color(ACCENT_DARK)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |el| {
                        el.bg(CARD)
                            .text_color(TEXT)
                            .hover(|s| s.bg(ROW_ALT))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cb_select(this, TickerDropdownAction::SelectYahoo(sym_sel.clone()), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(format!("{sym} · {label}")),
                    );
                if is_custom {
                    row = row.child(
                        div()
                            .id(format!("chart-yahoo-rm-{sym}"))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(if active { ACCENT_DARK } else { MUTED })
                            .hover(|s| s.bg(DOWN_BG).text_color(DOWN_FG))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                }),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cb_remove(
                                    this,
                                    TickerDropdownAction::RemoveCustomYahoo(sym_rem.clone()),
                                    cx,
                                );
                            })),
                    );
                }
                list = list.child(row);
            }
        }

        if !filtered_binance.is_empty() {
            list = list.child(
                div()
                    .px_2p5()
                    .pt_2()
                    .pb_0p5()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child("CRYPTO · BINANCE"),
            );
            for sym in filtered_binance {
                let active = state
                    .active_binance_symbol
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(sym));
                let cb_select = on_ticker_action.clone();
                let label = binance_symbol_label(sym);
                let sym_sel = sym.to_string();
                list = list.child(
                    div()
                        .id(format!("chart-binance-{sym}"))
                        .px_2p5()
                        .py_1p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_xs()
                        .when(active, |el| {
                            el.bg(ACCENT)
                                .text_color(ACCENT_DARK)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!active, |el| {
                            el.bg(CARD)
                                .text_color(TEXT)
                                .hover(|s| s.bg(ROW_ALT))
                        })
                        .child(format!("{sym} · {label}"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cb_select(
                                this,
                                TickerDropdownAction::SelectBinance(sym_sel.clone()),
                                cx,
                            );
                        })),
                );
            }
        }

        if no_matches && !has_add_row && state.ticker_search_error.is_none() {
            list = list.child(
                div()
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(MUTED)
                    .child("No matching symbols"),
            );
        }

        div()
            .id("chart-symbol-menu")
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .absolute()
            .top(px(38.))
            .left_0()
            .w(px(276.))
            .max_h(px(440.))
            .flex()
            .flex_col()
            .gap_1()
            .p_1p5()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .rounded_md()
            .shadow_lg()
            .child(search_box)
            .when_some(error_banner, |el, b| el.child(b))
            .when_some(add_row, |el, r| el.child(r))
            .child(list)
    });

    // Compact OHLCV + enabled indicators HUD bar (hovered bar or latest bar)
    let hud_idx = state
        .hovered_bar_idx
        .filter(|&i| i < state.bars.len())
        .or_else(|| state.bars.len().checked_sub(1));
    let hud_bar = hud_idx.and_then(|i| state.bars.get(i));
    let hud = match (hud_idx, hud_bar) {
        (Some(_i), Some(bar)) => {
            let up = bar.close >= bar.open;
            let c_color = if up { BULL_COLOR } else { BEAR_COLOR };
            let pct = if bar.open.abs() > f64::EPSILON {
                (bar.close - bar.open) / bar.open * 100.0
            } else {
                0.0
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap_3()
                .px_3()
                .py_1()
                .bg(ROW_ALT)
                .border_b_1()
                .border_color(BORDER)
                .text_xs()
                .child(
                    div()
                        .text_color(MUTED)
                        .child(format_timestamp(bar.timestamp, tf)),
                )
                .child(
                    div()
                        .text_color(MUTED)
                        .child(format!("O {}", format_price(bar.open))),
                )
                .child(
                    div()
                        .text_color(MUTED)
                        .child(format!("H {}", format_price(bar.high))),
                )
                .child(
                    div()
                        .text_color(MUTED)
                        .child(format!("L {}", format_price(bar.low))),
                )
                .child(
                    div()
                        .text_color(c_color)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("C {}", format_price(bar.close))),
                )
                .child(
                    div()
                        .text_color(MUTED)
                        .child(format!("V {}", format_volume(bar.volume))),
                )
                .child(div().text_color(c_color).child(format!("{pct:+.2}%")))
                .when(state.hovered_bar_idx.is_some(), |el| {
                    el.child(div().flex_1())
                        .child(div().pr_2().text_color(ACCENT).child("crosshair"))
                })
        }
        _ => div()
            .px_3()
            .py_1()
            .bg(ROW_ALT)
            .border_b_1()
            .border_color(BORDER)
            .text_xs()
            .text_color(MUTED)
            .child("No bars loaded yet."),
    };

    let legend = state
        .indicators
        .items
        .iter()
        .map(|inst| {
            let values = indicator_series
                .iter()
                .find(|(candidate, _)| candidate.id == inst.id)
                .map(|(_, values)| values);
            let idx = hud_idx.unwrap_or(0);
            let val = values
                .and_then(|v| v.get(idx).copied().flatten())
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "—".to_string());
            let label = match inst.kind {
                IndicatorType::Ma { kind, period } => format!("{} {}", kind.label(), period),
                IndicatorType::Vwap => "VWAP".to_string(),
                IndicatorType::Atr { period } => format!("ATR {period}"),
                IndicatorType::Rsi { period } => format!("RSI {period}"),
                IndicatorType::Bollinger {
                    period,
                    std_mult_tenths,
                } => format!("BB({period}, {:.1}σ)", std_mult_tenths as f32 / 10.0),
                IndicatorType::Macd {
                    fast,
                    slow,
                    signal,
                    variant,
                } => format!(
                    "MACD({fast},{slow},{signal} · {})",
                    match variant {
                        MacdVariant::ClassicEma => "Classic",
                        MacdVariant::ZeroLagDema => "Zero-Lag",
                        MacdVariant::Sma => "SMA",
                    }
                ),
            };
            let color = c(inst.color_hex);
            let button = |text: &'static str, action: IndicatorAction, id: String| {
                let cb = on_toggle_indicator.clone();
                div()
                    .id(id)
                    .px_1p5()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(MUTED)
                    .child(text)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| cb(this, action, cx)))
            };
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_0p5()
                .text_xs()
                .child(div().size(px(7.)).rounded_full().bg(color))
                .child(
                    div()
                        .text_color(if inst.visible { color } else { MUTED })
                        .child(format!("{label}  {val}")),
                )
                .child(button(
                    if inst.visible { "◉" } else { "○" },
                    IndicatorAction::Visible(inst.id),
                    format!("indicator-eye-{}", inst.id),
                ))
                .child(button(
                    "⚙",
                    IndicatorAction::Edit(inst.id),
                    format!("indicator-gear-{}", inst.id),
                ))
                .child(button(
                    "×",
                    IndicatorAction::Remove(inst.id),
                    format!("indicator-remove-{}", inst.id),
                ));
            if state.indicators.editing_id == Some(inst.id) {
                let instance_id = inst.id;
                let period = match inst.kind {
                    IndicatorType::Ma { period, .. }
                    | IndicatorType::Atr { period }
                    | IndicatorType::Rsi { period } => Some(period),
                    IndicatorType::Bollinger { period, .. } => Some(period),
                    _ => None,
                };
                if let Some(period) = period {
                    let mut editor = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_3()
                        .pb_1()
                        .text_xs();
                    if let IndicatorType::Ma { kind, .. } = inst.kind {
                        for (label, mk) in [("SMA", MaKind::Sma), ("EMA", MaKind::Ema)] {
                            let action = IndicatorAction::MaKind(inst.id, mk);
                            let cb = on_toggle_indicator.clone();
                            editor = editor.child(
                                div()
                                    .id(format!("indicator-kind-{}-{label}", inst.id))
                                    .px_1p5()
                                    .cursor_pointer()
                                    .when(kind == mk, |e| e.text_color(ACCENT))
                                    .child(label)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cb(this, action, cx)
                                    })),
                            );
                        }
                    }
                    editor = editor.child(button(
                        "−",
                        IndicatorAction::Step(inst.id, -1),
                        format!("indicator-minus-{}", inst.id),
                    ));
                    let cb = on_toggle_indicator.clone();
                    editor = editor.child(
                        div()
                            .id(format!("indicator-period-{}", inst.id))
                            .px_1p5()
                            .cursor_pointer()
                            .text_color(TEXT)
                            .child(period.to_string())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cb(this, IndicatorAction::Reset(instance_id), cx)
                            })),
                    );
                    editor = editor.child(button(
                        "+",
                        IndicatorAction::Step(inst.id, 1),
                        format!("indicator-plus-{}", inst.id),
                    ));
                    row = row.child(editor);
                }
                if let IndicatorType::Bollinger {
                    std_mult_tenths, ..
                } = inst.kind
                {
                    let mut e = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_3()
                        .pb_1()
                        .text_xs();
                    for (label, action) in [
                        ("−", IndicatorAction::BbMult(inst.id, -1)),
                        ("+", IndicatorAction::BbMult(inst.id, 1)),
                    ] {
                        let cb = on_toggle_indicator.clone();
                        e = e.child(
                            div()
                                .id(format!("bb-mult-{}-{label}", inst.id))
                                .px_1p5()
                                .cursor_pointer()
                                .text_color(TEXT)
                                .child(label)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cb(this, action, cx)
                                })),
                        );
                    }
                    let cb = on_toggle_indicator.clone();
                    e = e.child(
                        div()
                            .id(format!("bb-mult-reset-{}", instance_id))
                            .px_1p5()
                            .cursor_pointer()
                            .text_color(TEXT)
                            .child(format!("{:.1}σ", std_mult_tenths as f32 / 10.0))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cb(this, IndicatorAction::BbReset(instance_id), cx)
                            })),
                    );
                    row = row.child(e);
                }
                if let IndicatorType::Macd {
                    fast,
                    slow,
                    signal,
                    variant,
                } = inst.kind
                {
                    let mut e = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_3()
                        .pb_1()
                        .text_xs();
                    for v in MacdVariant::ALL {
                        let v = *v;
                        let cb = on_toggle_indicator.clone();
                        e = e.child(
                            div()
                                .id(format!("macd-var-{}-{v:?}", instance_id))
                                .px_1p5()
                                .cursor_pointer()
                                .when(v == variant, |x| x.text_color(ACCENT))
                                .child(v.label())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cb(this, IndicatorAction::MacdVariant(instance_id, v), cx)
                                })),
                        );
                    }
                    for (ch, val) in [('F', fast), ('S', slow), ('G', signal)] {
                        for delta in [-1, 1] {
                            let cb = on_toggle_indicator.clone();
                            e = e.child(
                                div()
                                    .id(format!("macd-{ch}-{delta}-{}", instance_id))
                                    .px_1p5()
                                    .cursor_pointer()
                                    .text_color(TEXT)
                                    .child(if delta < 0 {
                                        format!("{ch}−")
                                    } else {
                                        format!("{ch}+")
                                    })
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cb(
                                            this,
                                            IndicatorAction::MacdParam(instance_id, ch, delta),
                                            cx,
                                        )
                                    })),
                            );
                        }
                        let cb = on_toggle_indicator.clone();
                        e = e.child(
                            div()
                                .id(format!("macd-{ch}-value-{}", instance_id))
                                .px_1p5()
                                .cursor_pointer()
                                .text_color(ACCENT)
                                .child(val.to_string())
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cb(this, IndicatorAction::Reset(instance_id), cx)
                                })),
                        );
                    }
                    row = row.child(e);
                }
            }
            row
        })
        .fold(
            div().flex().flex_col().items_start().bg(CARD),
            |rows, row| rows.child(row),
        );

    // Canvas drawing closure data
    let range = state.viewport.visible_range(state.bars.len());
    let visible_bars: Vec<Bar> = state.bars[range.clone()].to_vec();
    let hovered_vis_idx = state.hovered_bar_idx.and_then(|idx| {
        if range.contains(&idx) {
            Some(idx - range.start)
        } else {
            None
        }
    });
    let hover_y = state.hover_y;
    let plot_geo_ref = Rc::clone(&state.plot_geo);
    let drawing_scale_ref = Rc::clone(&state.drawing_scale);
    let overlays_for_canvas = Rc::clone(&overlay_comp);
    let toggles_for_canvas = state.overlay_toggles;
    let style_for_canvas = overlay_style;
    let visible_range_for_canvas = range.clone();
    let (all_bars_for_canvas, raw_bars_for_canvas) = cached_bar_vectors(state);
    let extra_canvas: Option<(ExtraStudy, Rc<ExtraStudyData>)> = active_extra.zip(extra_data);
    let drawings_for_canvas = state.drawings.active(symbol);
    let show_drawings_for_canvas = state.show_drawings;
    let ruler_for_canvas = state.ruler;
    let drill_for_canvas = state
        .drill_context
        .as_ref()
        .filter(|d| d.matches_chart(symbol, tf))
        .cloned();
    let stretch_for_canvas = if active_stretch == StretchSpec::None {
        Rc::new(Vec::new())
    } else {
        cached_stretch_values(state, active_stretch)
    };
    let gold_box_active = state.active_template == ChartStrategyTemplate::GoldBox;
    let gold_boxes_for_canvas = if gold_box_active && studies_allowed_for_tf(tf) {
        cached_gold_box_windows(state, tf)
    } else {
        Rc::new(Vec::new())
    };
    let breakout_for_canvas = if volatility_breakout {
        cached_chart_breakouts(
            state,
            base_anchor,
            active_stretch,
            session_pair,
            active_filter,
        )
    } else {
        Rc::new(Vec::new())
    };
    let breakout_source_for_canvas = raw_bars_for_canvas;

    let visible_indicator_series: Vec<(IndicatorInstance, Vec<Option<f64>>)> = indicator_series
        .iter()
        .filter(|(inst, _)| inst.visible)
        .map(|(inst, values)| {
            (
                inst.clone(),
                values.get(range.clone()).unwrap_or(&[]).to_vec(),
            )
        })
        .collect();
    let visible_range_for_vwap = range.clone();
    let symbol_for_canvas = symbol.to_string();

    let chart_canvas = canvas(
        |_bounds, _window, _cx| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let bx = f32::from(bounds.origin.x);
            let by = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);

            let plot_left = bx + PAD_LEFT;
            let plot_top = by + PAD_TOP;
            let plot_width = (bw - PAD_LEFT - PRICE_AXIS_WIDTH).max(1.0);
            let plot_height = (bh - PAD_TOP - TIME_AXIS_HEIGHT).max(1.0);

            plot_geo_ref.set(Some(PlotGeometry {
                origin_x: plot_left,
                origin_y: plot_top,
                width: plot_width,
                height: plot_height,
            }));

            // Background & axis separator lines
            paint_plot_frame(
                window,
                bounds,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
            );

            if visible_bars.is_empty() {
                paint_empty_message(
                    window,
                    cx,
                    "No bars available for this study / symbol.",
                    plot_left,
                    plot_top,
                    plot_height,
                );
                return;
            }

            let has_volume = show_volume_for_canvas
                && visible_bars
                    .iter()
                    .any(|b| b.volume > 0.0 && b.volume.is_finite());
            let has_rsi = visible_indicator_series
                .iter()
                .any(|(inst, _)| matches!(inst.kind, IndicatorType::Rsi { .. }));
            let has_macd = visible_indicator_series
                .iter()
                .any(|(inst, _)| matches!(inst.kind, IndicatorType::Macd { .. }));
            let has_macdv = show_macdv_for_canvas && macdv_for_canvas.is_some();
            let macdv_area_h = if has_macdv {
                (plot_height * 0.28).clamp(96.0, 148.0)
            } else {
                0.0
            };
            let macdv_gap = if has_macdv { 8.0 } else { 0.0 };
            let macd_area_h = if has_macd {
                (plot_height * 0.22).clamp(58.0, 82.0)
            } else {
                0.0
            };
            let macd_gap = if has_macd { 8.0 } else { 0.0 };
            let rsi_area_h = if has_rsi {
                (plot_height * 0.20).clamp(48.0, 80.0)
            } else {
                0.0
            };
            let rsi_gap = if has_rsi { 8.0 } else { 0.0 };
            let upper_height =
                (plot_height - rsi_area_h - rsi_gap - macd_area_h - macd_gap - macdv_area_h - macdv_gap).max(40.0);
            let vol_area_h = if has_volume {
                (upper_height * VOL_HEIGHT_FRAC).max(20.0)
            } else {
                0.0
            };
            let vol_gap = if has_volume { 6.0 } else { 0.0 };
            let price_area_h = (upper_height - vol_area_h - vol_gap).max(10.0);
            let mut extra_levels = visible_overlay_levels(
                &overlays_for_canvas.overlays,
                &visible_range_for_canvas,
                &toggles_for_canvas,
            );
            if let Some((es, ref data)) = extra_canvas {
                extra_levels.extend(data.levels(es));
            }
            let drill_ray_span = drill_for_canvas.as_ref().and_then(|d| {
                let end_ts = drill_ray_end_ts(&all_bars_for_canvas, d);
                drill_ray_x_span(&visible_bars, d.source_open_ts, end_ts, plot_left, plot_width)
            });
            if let Some(ref d) = drill_for_canvas {
                if drill_ray_span.is_some() {
                    extra_levels.push(d.high);
                    extra_levels.push(d.low);
                }
            }
            let scale = PriceScale::from_bars_with_levels(
                &visible_bars,
                &extra_levels,
                plot_top,
                price_area_h,
            );
            drawing_scale_ref.set(Some(scale));

            if show_sessions_for_canvas {
                let mut last_day = None;
                let boxes =
                    bajang_core::sessions::compute_session_boxes(&to_ohlcv_bars(&visible_bars));
                let mut marks: Vec<(usize, &'static str, Rgba)> = boxes
                    .iter()
                    .map(|b| {
                        (
                            b.start_idx,
                            match b.session {
                                bajang_core::sessions::MarketSession::Asian => "A",
                                bajang_core::sessions::MarketSession::London => "L",
                                bajang_core::sessions::MarketSession::NewYork => "NY",
                            },
                            match b.session {
                                bajang_core::sessions::MarketSession::Asian => c(0x55aaff),
                                bajang_core::sessions::MarketSession::London => c(0xffbb55),
                                bajang_core::sessions::MarketSession::NewYork => c(0xbb88ff),
                            },
                        )
                    })
                    .collect();
                for (idx, bar) in visible_bars.iter().enumerate() {
                    let day = bar.timestamp.div_euclid(86_400);
                    if last_day.is_some_and(|d| d != day) {
                        marks.push((idx, "", MUTED));
                    }
                    last_day = Some(day);
                }
                for (idx, tag, color) in marks {
                    if idx >= visible_bars.len() {
                        continue;
                    }
                    let x = plot_left + idx as f32 * plot_width / visible_bars.len() as f32;
                    let mut y = plot_top;
                    while y < plot_top + price_area_h {
                        window.paint_quad(fill(
                            Bounds::new(point(px(x), px(y)), size(px(1.0), px(3.0))),
                            with_alpha(color, 0.42),
                        ));
                        y += 6.0;
                    }
                    if !tag.is_empty() {
                        let label = SharedString::from(tag);
                        let run = TextRun {
                            len: label.len(),
                            font: font("sans-serif"),
                            color: with_alpha(color, 0.8).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window
                            .text_system()
                            .shape_line(label, px(9.0), &[run], None);
                        let _ = line.paint(
                            point(px(x + 2.0), px(plot_top + 2.0)),
                            px(11.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
            if show_daily_for_canvas {
                for idx in daily_demarker_indices(&visible_bars) {
                    let x = plot_left + idx as f32 * plot_width / visible_bars.len() as f32;
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(plot_top)), size(px(1.5), px(price_area_h))),
                        with_alpha(c(0x7d91b8), 0.72),
                    ));
                    let label = SharedString::from("D");
                    let run = TextRun {
                        len: label.len(),
                        font: font("sans-serif"),
                        color: with_alpha(MUTED, 0.75).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window
                        .text_system()
                        .shape_line(label, px(8.0), &[run], None);
                    let _ = line.paint(
                        point(px(x + 3.0), px(plot_top + 13.0)),
                        px(10.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
            if show_weekly_for_canvas {
                for idx in weekly_demarker_indices(&visible_bars) {
                    let x = plot_left + idx as f32 * plot_width / visible_bars.len() as f32;
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(plot_top)), size(px(1.5), px(price_area_h))),
                        with_alpha(c(0x9b7ac4), 0.72),
                    ));
                    let label = SharedString::from("WK");
                    let run = TextRun {
                        len: label.len(),
                        font: font("sans-serif"),
                        color: with_alpha(MUTED, 0.8).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window
                        .text_system()
                        .shape_line(label, px(8.0), &[run], None);
                    let _ = line.paint(
                        point(px(x + 2.0), px(plot_top + 2.0)),
                        px(10.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }

            // Drawings use their timestamp anchors against the currently visible bars.
            let anchors: Vec<(i64, f64)> = visible_bars
                .iter()
                .map(|b| (b.timestamp, b.close))
                .collect();
            let drawing_x = |ts| crate::drawings::timestamp_x(ts, &anchors, plot_left, plot_width);
            let paint_segment =
                |window: &mut Window, x1: f32, y1: f32, x2: f32, y2: f32, color: Rgba| {
                    let mut path = PathBuilder::stroke(px(1.5));
                    path.move_to(point(px(x1), px(y1)));
                    path.line_to(point(px(x2), px(y2)));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
            if show_drawings_for_canvas {
            for (drawing_idx, item) in drawings_for_canvas.items.iter().enumerate() {
                let drawing_color = if drawings_for_canvas.selected == Some(drawing_idx) {
                    c(0xb8e6ff)
                } else {
                    ACCENT
                };
                match *item {
                    Drawing::VLine { timestamp } => {
                        if crate::drawings::timestamp_in_range(timestamp, &anchors) {
                            if let Some(x) = drawing_x(timestamp) {
                                for yy in
                                    (plot_top as i32..(plot_top + price_area_h) as i32).step_by(9)
                                {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(x), px(yy as f32)),
                                            size(px(1.5), px(5.0)),
                                        ),
                                        with_alpha(drawing_color, 0.9),
                                    ));
                                }
                                if drawings_for_canvas.selected == Some(drawing_idx) {
                                    let y = plot_top + price_area_h / 2.;
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(x - 3.), px(y - 3.)),
                                            size(px(6.), px(6.)),
                                        ),
                                        c(0xffffff),
                                    ));
                                }
                            }
                        }
                    }
                    Drawing::HLine { price, start_ts } if price.is_finite() => {
                        let Some(line_start_x) = crate::drawings::hline_ray_start_x(
                            start_ts, &anchors, plot_left, plot_width,
                        ) else {
                            continue;
                        };
                        let y = scale.price_to_y(price);
                        for xx in (line_start_x as i32..(plot_left + plot_width) as i32).step_by(9) {
                            window.paint_quad(fill(
                                Bounds::new(point(px(xx as f32), px(y)), size(px(5.0), px(1.5))),
                                drawing_color,
                            ));
                        }
                        crate::extra_studies::paint_axis_tag(
                            window,
                            cx,
                            plot_left + plot_width,
                            y,
                            PRICE_AXIS_WIDTH,
                            format_price(price).into(),
                            drawing_color,
                            ACCENT_DARK,
                            TEXT,
                        );
                        if drawings_for_canvas.selected == Some(drawing_idx) {
                            let x = (line_start_x + plot_left + plot_width) / 2.;
                            window.paint_quad(fill(
                                Bounds::new(point(px(x - 3.), px(y - 3.)), size(px(6.), px(6.))),
                                c(0xffffff),
                            ));
                        }
                    }
                    Drawing::Trendline { p1, p2 } | Drawing::Box { p1, p2 } => {
                        if let (Some(x1), Some(x2)) =
                            (drawing_x(p1.timestamp), drawing_x(p2.timestamp))
                        {
                            let y1 = scale.price_to_y(p1.price);
                            let y2 = scale.price_to_y(p2.price);
                            if matches!(item, Drawing::Box { .. }) {
                                let left = x1.min(x2);
                                let top = y1.min(y2);
                                let w = (x2 - x1).abs().max(1.0);
                                let h = (y2 - y1).abs().max(1.0);
                                window.paint_quad(fill(
                                    Bounds::new(point(px(left), px(top)), size(px(w), px(h))),
                                    with_alpha(ACCENT, 0.10),
                                ));
                                paint_segment(window, left, top, left + w, top, drawing_color);
                                paint_segment(
                                    window,
                                    left,
                                    top + h,
                                    left + w,
                                    top + h,
                                    drawing_color,
                                );
                                paint_segment(window, left, top, left, top + h, drawing_color);
                                paint_segment(
                                    window,
                                    left + w,
                                    top,
                                    left + w,
                                    top + h,
                                    drawing_color,
                                );
                            } else {
                                paint_segment(window, x1, y1, x2, y2, drawing_color);
                            }
                            if drawings_for_canvas.selected == Some(drawing_idx) {
                                for (hx, hy) in [(x1, y1), (x2, y2)] {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(hx - 3.), px(hy - 3.)),
                                            size(px(6.), px(6.)),
                                        ),
                                        c(0xffffff),
                                    ));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some(p1) = drawings_for_canvas.pending {
                if matches!(
                    drawings_for_canvas.tool,
                    DrawingTool::Box | DrawingTool::Trendline
                ) {
                    if let (Some(x1), Some(vi), Some(cursor_y)) =
                        (drawing_x(p1.timestamp), hovered_vis_idx, hover_y)
                    {
                        if let Some(bar) = visible_bars.get(vi) {
                            let x2 = drawing_x(bar.timestamp).unwrap_or(x1);
                            let y1 = scale.price_to_y(p1.price);
                            if drawings_for_canvas.tool == DrawingTool::Trendline {
                                paint_segment(
                                    window,
                                    x1,
                                    y1,
                                    x2,
                                    cursor_y,
                                    with_alpha(ACCENT, 0.65),
                                );
                            } else {
                                let left = x1.min(x2);
                                let top = y1.min(cursor_y);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(left), px(top)),
                                        size(
                                            px((x2 - x1).abs().max(1.0)),
                                            px((cursor_y - y1).abs().max(1.0)),
                                        ),
                                    ),
                                    with_alpha(ACCENT, 0.08),
                                ));
                            }
                        }
                    }
                }
            }
            }

            // Ephemeral Crosshair Ruler / Measure overlay (always visible even in Clean mode).
            if let Some(ruler) = ruler_for_canvas {
                let p1 = ruler.start;
                let p2 = ruler.end;
                let valid = plot_width >= 8.0
                    && price_area_h >= 8.0
                    && p1.price.is_finite()
                    && p2.price.is_finite()
                    && (scale.max - scale.min).abs() > 0.0;
                if valid {
                    if let (Some(x1), Some(x2)) = (drawing_x(p1.timestamp), drawing_x(p2.timestamp))
                    {
                        let y1 = scale.price_to_y(p1.price);
                        let y2 = scale.price_to_y(p2.price);
                        if x1.is_finite() && x2.is_finite() && y1.is_finite() && y2.is_finite() {
                            let is_up = p2.price >= p1.price;
                            let (bg_tok, fg_tok) = if is_up {
                                (UP_BG, UP_FG)
                            } else {
                                (DOWN_BG, DOWN_FG)
                            };
                            let left = x1.min(x2);
                            let top = y1.min(y2);
                            let w = (x2 - x1).abs().max(1.0);
                            let h = (y2 - y1).abs().max(1.0);
                            window.paint_quad(fill(
                                Bounds::new(point(px(left), px(top)), size(px(w), px(h))),
                                with_alpha(bg_tok, 0.45),
                            ));
                            let border_color = with_alpha(fg_tok, 0.85);
                            paint_segment(window, left, top, left + w, top, border_color);
                            paint_segment(window, left, top + h, left + w, top + h, border_color);
                            paint_segment(window, left, top, left, top + h, border_color);
                            paint_segment(window, left + w, top, left + w, top + h, border_color);
                            paint_segment(window, x1, y1, x2, y2, with_alpha(fg_tok, 0.55));
                            for (dx, dy) in [(x1, y1), (x2, y2)] {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(dx - 3.0), px(dy - 3.0)),
                                        size(px(6.0), px(6.0)),
                                    ),
                                    fg_tok,
                                ));
                            }
                            let bi = visible_bars
                                .iter()
                                .position(|b| b.timestamp == p1.timestamp);
                            let bj = visible_bars
                                .iter()
                                .position(|b| b.timestamp == p2.timestamp);
                            let bar_delta = match (bi, bj) {
                                (Some(i), Some(j)) => j as isize - i as isize,
                                _ => 0,
                            };
                            let [line1_str, line2_str] = crate::drawings::format_ruler_lines(
                                &symbol_for_canvas,
                                p1,
                                p2,
                                bar_delta,
                            );
                            let label1 = SharedString::from(line1_str);
                            let label2 = SharedString::from(line2_str);
                            let run1 = TextRun {
                                len: label1.len(),
                                font: font("sans-serif"),
                                color: fg_tok.into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let run2 = TextRun {
                                len: label2.len(),
                                font: font("sans-serif"),
                                color: TEXT.into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped1 = window.text_system().shape_line(
                                label1,
                                px(11.0),
                                &[run1],
                                None,
                            );
                            let shaped2 = window.text_system().shape_line(
                                label2,
                                px(10.5),
                                &[run2],
                                None,
                            );
                            let badge_w = f32::from(shaped1.width).max(f32::from(shaped2.width)) + 16.0;
                            let badge_h = 34.0_f32;
                            let (bx, by) = crate::drawings::clamp_ruler_badge(
                                x2,
                                y2,
                                badge_w,
                                badge_h,
                                plot_left,
                                plot_top,
                                plot_width,
                                price_area_h,
                            );
                            let badge_bounds =
                                Bounds::new(point(px(bx), px(by)), size(px(badge_w), px(badge_h)));
                            window.paint_quad(fill(badge_bounds, with_alpha(CARD, 0.94)));
                            window.paint_quad(
                                fill(badge_bounds, with_alpha(CARD, 0.0))
                                    .border_color(with_alpha(fg_tok, 0.75))
                                    .border_widths(px(1.0)),
                            );
                            let _ = shaped1.paint(
                                point(px(bx + 8.0), px(by + 3.0)),
                                px(14.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            let _ = shaped2.paint(
                                point(px(bx + 8.0), px(by + 18.0)),
                                px(14.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }
                }
            }

            // Horizontal grid lines + right-side price axis labels
            paint_price_grid_and_axis(window, cx, &scale, plot_left, plot_width, 5);

            // Volume panel separator + histogram
            let max_vol = if has_volume {
                visible_bars
                    .iter()
                    .map(|b| if b.volume.is_finite() { b.volume } else { 0.0 })
                    .fold(0.0_f64, f64::max)
            } else {
                0.0
            };
            let vol_bottom = plot_top + upper_height;
            if has_volume && max_vol > 0.0 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_left), px(vol_bottom - vol_area_h - 3.0)),
                        size(px(plot_width), px(1.0)),
                    ),
                    GRID_COLOR,
                ));
            }

            // Candlesticks + volume bars
            let n = visible_bars.len();
            let slot_w = plot_width / n as f32;
            let body_w = (slot_w * 0.66).clamp(1.0, 18.0);
            let wick_w = if slot_w >= 4.0 { 1.25 } else { 1.0 };

            // Session Box overlays drawn behind candlesticks
            paint_session_boxes(
                window,
                &overlays_for_canvas.overlays,
                &visible_range_for_canvas,
                &toggles_for_canvas,
                &style_for_canvas,
                plot_left,
                plot_width,
                slot_w,
                |p| scale.price_to_y(p),
                plot_top,
                price_area_h,
            );

            for (i, bar) in visible_bars.iter().enumerate() {
                let cx_pos = plot_left + (i as f32 + 0.5) * slot_w;
                let is_bull = bar.close >= bar.open;
                let color = if is_bull { BULL_COLOR } else { BEAR_COLOR };

                // Wick
                let y_high = scale.price_to_y(bar.high);
                let y_low = scale.price_to_y(bar.low);
                let wick_top = y_high.min(y_low);
                let wick_h = (y_low - y_high).abs().max(1.0);
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(cx_pos - wick_w * 0.5), px(wick_top)),
                        size(px(wick_w), px(wick_h)),
                    ),
                    color,
                ));

                // Body (min 1.0px height so flat/doji bars remain crisp)
                let y_open = scale.price_to_y(bar.open);
                let y_close = scale.price_to_y(bar.close);
                let body_top = y_open.min(y_close);
                let body_h = (y_close - y_open).abs().max(1.0);
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(cx_pos - body_w * 0.5), px(body_top)),
                        size(px(body_w), px(body_h)),
                    ),
                    color,
                ));

                // Volume histogram bar
                if has_volume && max_vol > 0.0 && bar.volume > 0.0 {
                    let frac = (bar.volume / max_vol).clamp(0.0, 1.0) as f32;
                    let vh = (frac * vol_area_h).max(1.0);
                    let vcolor = if is_bull {
                        BULL_VOL_COLOR
                    } else {
                        BEAR_VOL_COLOR
                    };
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(cx_pos - body_w * 0.5), px(vol_bottom - vh)),
                            size(px(body_w), px(vh)),
                        ),
                        vcolor,
                    ));
                }
            }

            // IB High/Low lines, 0.5x extension lines, break markers & axis tags
            paint_overlay_lines_and_markers(
                window,
                cx,
                &overlays_for_canvas.overlays,
                &visible_range_for_canvas,
                &visible_bars,
                &toggles_for_canvas,
                &style_for_canvas,
                plot_left,
                plot_width,
                plot_top,
                price_area_h,
                PRICE_AXIS_WIDTH,
                slot_w,
                |p| scale.price_to_y(p),
                format_price,
            );

            if gold_box_active && studies_allowed_for_tf(tf) && !gold_boxes_for_canvas.is_empty() {
                paint_gold_boxes(
                    &gold_boxes_for_canvas,
                    visible_range_for_canvas.start,
                    visible_bars.len(),
                    plot_left,
                    plot_width,
                    plot_top,
                    price_area_h,
                    toggles_for_canvas.levels.all_quadrants_selected(),
                    |p| scale.price_to_y(p),
                    window,
                    cx,
                );
            }

            if volatility_breakout && studies_allowed_for_tf(tf) {
                for day in breakout_for_canvas.iter() {
                    let (base, offset) = (day.base, day.offset);
                    let start_ts = day.start_ts;
                    let end_ts = day.end_ts;
                    let first = visible_bars
                        .iter()
                        .position(|bar| bar.timestamp >= start_ts);
                    let last = visible_bars.iter().rposition(|bar| bar.timestamp < end_ts);
                    let (Some(first), Some(last)) = (first, last) else {
                        continue;
                    };
                    if first > last {
                        continue;
                    }
                    let x1 = plot_left + first as f32 * slot_w;
                    let x2 = plot_left + (last + 1) as f32 * slot_w;
                    let upper = base + offset;
                    let lower = base - offset;
                    let segment_color = match day.session {
                        Some(bajang_core::sessions::MarketSession::London) => c(0x60a5fa),
                        Some(bajang_core::sessions::MarketSession::NewYork) => c(0xfbbf24),
                        _ => overlay_style.accent,
                    };
                    if toggles_for_canvas.session_box {
                        let y = scale.price_to_y(base);
                        if y >= plot_top && y <= plot_top + price_area_h {
                            crate::overlays::paint_dashed_hline(
                                window,
                                x1,
                                x2,
                                y,
                                1.6,
                                8.0,
                                0.0,
                                with_alpha(segment_color, 0.9),
                            );
                        }
                    }
                    if toggles_for_canvas.ib_levels {
                        for price in [upper, lower] {
                            let y = scale.price_to_y(price);
                            if y >= plot_top && y <= plot_top + price_area_h {
                                crate::overlays::paint_dashed_hline(
                                    window,
                                    x1,
                                    x2,
                                    y,
                                    1.25,
                                    5.0,
                                    4.0,
                                    with_alpha(segment_color, 0.72),
                                );
                            }
                        }
                    }
                    for (multiple, enabled) in [
                        (0.5, toggles_for_canvas.levels.ext_05),
                        (1.0, toggles_for_canvas.levels.ext_10),
                        (1.5, toggles_for_canvas.levels.ext_15),
                        (2.0, toggles_for_canvas.levels.ext_20),
                    ] {
                        if enabled {
                            for price in [upper + offset * multiple, lower - offset * multiple] {
                                let y = scale.price_to_y(price);
                                if y >= plot_top && y <= plot_top + price_area_h {
                                    crate::overlays::paint_dashed_hline(
                                        window,
                                        x1,
                                        x2,
                                        y,
                                        1.0,
                                        3.0,
                                        4.0,
                                        with_alpha(segment_color, 0.5),
                                    );
                                }
                            }
                        }
                    }
                    if toggles_for_canvas.break_markers {
                        let day_start = day.start_ts;
                        let day_end = day.end_ts;
                        let marker = breakout_source_for_canvas
                            .iter()
                            .filter(|bar| bar.timestamp >= day_start && bar.timestamp < day_end)
                            .find(|bar| bar.close > upper || bar.close < lower)
                            .and_then(|bar| {
                                crate::overlays::timestamp_bar_index(bar.timestamp, &visible_bars)
                                    .map(|index| (index, bar.close > upper))
                            });
                        if let Some((index, is_upper)) =
                            marker.filter(|(index, _)| *index >= first && *index <= last)
                        {
                            let x = plot_left + index as f32 * slot_w + slot_w * 0.5;
                            let y = scale.price_to_y(if is_upper { upper } else { lower });
                            if y >= plot_top && y <= plot_top + price_area_h {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(x - 3.0), px(y - 3.0)),
                                        size(px(6.0), px(6.0)),
                                    ),
                                    overlay_style.accent,
                                ));
                            }
                        }
                    }
                }
            }

            // Stretch triggers share each session's NY-close boundary and leave
            // the solid IB levels visible beneath them.
            if studies_allowed_for_tf(tf) && active_stretch != StretchSpec::None {
                for ov in overlays_for_canvas.overlays.iter() {
                    if ov.is_fixture || ov.session_end_ts <= 0 {
                        continue;
                    }
                    let utc_day = ov.session_end_ts.div_euclid(86_400);
                    let close = crate::overlays::new_york_close_utc(utc_day);
                    let offset = if close - utc_day * 86_400 == 21 * 3_600 {
                        -4 * 3_600
                    } else {
                        -5 * 3_600
                    };
                    let day_key = (close - 1 + offset).div_euclid(86_400);
                    let Some(stretch) = stretch_for_canvas
                        .iter()
                        .find(|(key, value)| *key == day_key && value.is_some())
                        .and_then(|(_, value)| *value)
                    else {
                        continue;
                    };
                    let (upper, lower) =
                        crate::overlays::stretch_trigger_levels(ov.ib_high, ov.ib_low, stretch);
                    let start_idx = ov.ib_end_idx.saturating_sub(visible_range_for_canvas.start);
                    let end_idx = ov
                        .session_end_idx
                        .saturating_sub(visible_range_for_canvas.start);
                    let x1 = (plot_left + start_idx as f32 * slot_w)
                        .clamp(plot_left, plot_left + plot_width);
                    let x2 = (plot_left + end_idx as f32 * slot_w)
                        .clamp(plot_left, plot_left + plot_width);
                    if x2 <= x1 {
                        continue;
                    }
                    for price in [upper, lower] {
                        let y = scale.price_to_y(price);
                        if y >= plot_top && y <= plot_top + price_area_h {
                            crate::overlays::paint_dashed_hline(
                                window,
                                x1,
                                x2,
                                y,
                                1.25,
                                5.0,
                                4.0,
                                with_alpha(overlay_style.accent, 0.72),
                            );
                        }
                    }
                }
            }

            // Slice 8b IB extras: quadrant midlines + ±1.0x IB-width projections
            // Legacy fixture painter remains wired for its existing helper API;
            // the individual selected levels are painted immediately below.
            paint_ib_quadrants_and_ext(
                window,
                &overlays_for_canvas.overlays,
                &visible_range_for_canvas,
                &toggles_for_canvas,
                &style_for_canvas,
                plot_left,
                plot_width,
                plot_top,
                price_area_h,
                slot_w,
                |p| scale.price_to_y(p),
            );
            paint_selected_overlay_levels(
                window,
                cx,
                &overlays_for_canvas.overlays,
                &visible_range_for_canvas,
                toggles_for_canvas.levels,
                &style_for_canvas,
                plot_left,
                plot_width,
                plot_top,
                price_area_h,
                PRICE_AXIS_WIDTH,
                slot_w,
                |p| scale.price_to_y(p),
            );

            // Slice 8b extra studies: only the active study's overlays are drawn
            if let Some((es, ref data)) = extra_canvas {
                let plot_bottom = plot_top + price_area_h;
                match es {
                    ExtraStudy::GapFill => {
                        if let Some(g) = &data.gap_fill {
                            paint_gap_fill(
                                window,
                                cx,
                                g,
                                &all_bars_for_canvas,
                                &visible_range_for_canvas,
                                plot_left,
                                plot_width,
                                plot_top,
                                price_area_h,
                                PRICE_AXIS_WIDTH,
                                slot_w,
                                |p| scale.price_to_y(p),
                                format_price,
                            );
                        }
                    }
                    ExtraStudy::MidnightOpen => {
                        if let Some((idx, price)) = data.midnight_open {
                            paint_midnight_open(
                                window,
                                cx,
                                idx,
                                price,
                                &visible_range_for_canvas,
                                plot_left,
                                plot_width,
                                plot_top,
                                price_area_h,
                                PRICE_AXIS_WIDTH,
                                slot_w,
                                |p| scale.price_to_y(p),
                                format_price,
                            );
                        }
                    }
                    ExtraStudy::WeeklyOpen => {
                        if let Some((idx, price)) = data.weekly_open {
                            paint_weekly_open(
                                window,
                                cx,
                                idx,
                                price,
                                plot_left,
                                plot_width,
                                plot_top,
                                plot_bottom,
                                PRICE_AXIS_WIDTH,
                                |p| scale.price_to_y(p),
                                format_price,
                            );
                        }
                    }
                    ExtraStudy::SessionPivots => {
                        if let Some(pivots) = &data.pivots {
                            paint_session_pivots(
                                window,
                                cx,
                                pivots,
                                plot_left,
                                plot_width,
                                plot_top,
                                plot_bottom,
                                PRICE_AXIS_WIDTH,
                                |p| scale.price_to_y(p),
                                format_price,
                            );
                        }
                    }
                    ExtraStudy::InsideBars => {
                        for idx in &data.inside_bars {
                            if *idx >= visible_range_for_canvas.start
                                && *idx < visible_range_for_canvas.end
                            {
                                let x = plot_left
                                    + ((*idx - visible_range_for_canvas.start) as f32 + 0.5)
                                        * slot_w;
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(x - 2.5), px(plot_bottom - 5.0)),
                                        size(px(5.0), px(5.0)),
                                    ),
                                    c(0xfbbf24),
                                ));
                            }
                        }
                    }
                    ExtraStudy::OutsideDay => {
                        if let Some(d) = data.outside_day {
                            for (label, price, color, dashed) in [
                                ("Prior High", d.prior_high, c(0x38bdf8), true),
                                ("Prior Low", d.prior_low, c(0x38bdf8), true),
                                ("Today High", d.high, c(0x34d399), false),
                                ("Today Low", d.low, c(0xf87171), false),
                            ] {
                                if label.starts_with("Today")
                                    && !(if label.ends_with("High") {
                                        d.broke_high
                                    } else {
                                        d.broke_low
                                    })
                                {
                                    continue;
                                }
                                let y = scale.price_to_y(price);
                                if dashed {
                                    crate::overlays::paint_dashed_hline(
                                        window,
                                        plot_left,
                                        plot_left + plot_width,
                                        y,
                                        1.0,
                                        5.0,
                                        4.0,
                                        color,
                                    );
                                } else {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(plot_left), px(y)),
                                            size(px(plot_width), px(1.0)),
                                        ),
                                        color,
                                    ));
                                }
                                crate::extra_studies::paint_axis_tag(
                                    window,
                                    cx,
                                    plot_left + plot_width,
                                    y,
                                    PRICE_AXIS_WIDTH,
                                    format!(
                                        "{} {}",
                                        if label.starts_with("Prior") { "P" } else { "T" },
                                        format_price(price)
                                    )
                                    .into(),
                                    ROW_ALT,
                                    color,
                                    TEXT,
                                );
                            }
                        }
                    }
                    ExtraStudy::OpeningCandle => {
                        if let Some(d) = data.opening_candle {
                            let color = match d.direction {
                                CandleDirection::Bullish => BULL_COLOR,
                                CandleDirection::Bearish => BEAR_COLOR,
                                CandleDirection::Doji => MUTED,
                            };
                            let day_indices: Vec<usize> = all_bars_for_canvas
                                .iter()
                                .enumerate()
                                .filter(|(_, b)| b.timestamp.div_euclid(86_400) == d.date_key)
                                .map(|(i, _)| i)
                                .collect();
                            if let Some(first) = day_indices.first() {
                                let end_idx = day_indices
                                    .get(d.window_bars.saturating_sub(1))
                                    .copied()
                                    .unwrap_or(*day_indices.last().unwrap_or(first));
                                if *first < visible_range_for_canvas.end
                                    && end_idx >= visible_range_for_canvas.start
                                {
                                    let x0 = plot_left
                                        + (*first as isize
                                            - visible_range_for_canvas.start as isize)
                                            .max(0)
                                            as f32
                                            * slot_w;
                                    let x1 = plot_left
                                        + ((end_idx + 1)
                                            .saturating_sub(visible_range_for_canvas.start))
                                            as f32
                                            * slot_w;
                                    let y0 = scale.price_to_y(d.high);
                                    let y1 = scale.price_to_y(d.low);
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(x0), px(y0.min(y1))),
                                            size(
                                                px((x1 - x0).max(slot_w)),
                                                px((y1 - y0).abs().max(1.0)),
                                            ),
                                        ),
                                        with_alpha(color, 0.10),
                                    ));
                                }
                            }
                            for price in [d.open, d.close] {
                                let y = scale.price_to_y(price);
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(plot_left), px(y)),
                                        size(px(plot_width), px(1.0)),
                                    ),
                                    color,
                                ));
                            }
                        }
                    }
                    ExtraStudy::MarketSessions => {
                        use bajang_core::sessions::MarketSession;
                        let boxes: Vec<_> = data
                            .session_boxes
                            .iter()
                            .filter(|b| {
                                b.start_idx < visible_range_for_canvas.end
                                    && b.end_idx >= visible_range_for_canvas.start
                            })
                            .collect();
                        for b in &boxes {
                            let (label, color) = match b.session {
                                MarketSession::Asian => ("Asian", c(0xa78bfa)),
                                MarketSession::London => ("London", c(0x60a5fa)),
                                MarketSession::NewYork => ("NY", c(0xfbbf24)),
                            };
                            let first = b.start_idx.max(visible_range_for_canvas.start);
                            let last = b
                                .end_idx
                                .min(visible_range_for_canvas.end.saturating_sub(1));
                            let x0 = plot_left
                                + (first - visible_range_for_canvas.start) as f32 * slot_w;
                            let x1 = plot_left
                                + (last - visible_range_for_canvas.start + 1) as f32 * slot_w;
                            let ya = scale.price_to_y(b.high);
                            let yb = scale.price_to_y(b.low);
                            let top = ya.min(yb).max(plot_top);
                            let bottom = ya.max(yb).min(plot_bottom);
                            if bottom > top {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(x0), px(top)),
                                        size(px((x1 - x0).max(1.0)), px(bottom - top)),
                                    ),
                                    with_alpha(color, 0.10),
                                ));
                                for y in [ya, yb] {
                                    if y >= plot_top && y <= plot_bottom {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(px(x0), px(y)),
                                                size(px((x1 - x0).max(1.0)), px(1.0)),
                                            ),
                                            with_alpha(color, 0.65),
                                        ));
                                    }
                                }
                            }
                            let latest = !boxes.iter().any(|other| {
                                other.session == b.session && other.end_idx > b.end_idx
                            });
                            if latest {
                                let tag_x = x0 + 3.0;
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(tag_x), px((top + 2.0).max(plot_top))),
                                        size(px(38.0), px(14.0)),
                                    ),
                                    with_alpha(color, 0.85),
                                ));
                                let run = TextRun {
                                    len: label.len(),
                                    font: font("sans-serif"),
                                    color: TEXT.into(),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let line = window.text_system().shape_line(
                                    label.into(),
                                    px(9.0),
                                    &[run],
                                    None,
                                );
                                let _ = line.paint(
                                    point(px(tag_x + 3.0), px((top + 4.0).max(plot_top))),
                                    px(10.0),
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                for (suffix, price) in [("H", b.high), ("L", b.low)] {
                                    crate::extra_studies::paint_axis_tag(
                                        window,
                                        cx,
                                        plot_left + plot_width,
                                        scale.price_to_y(price),
                                        PRICE_AXIS_WIDTH,
                                        format!("{} {}", suffix, format_price(price)).into(),
                                        ROW_ALT,
                                        color,
                                        TEXT,
                                    );
                                }
                            }
                        }
                    }
                    ExtraStudy::PowerHour => {
                        if let Some(day) =
                            data.power_hour.as_ref().and_then(|(days, _)| days.first())
                        {
                            let color = c(0xf97316);
                            for (label, price) in
                                [("PH Ref H", day.ref_high), ("PH Ref L", day.ref_low)]
                            {
                                if !price.is_finite() {
                                    continue;
                                }
                                let y = scale.price_to_y(price);
                                if !y.is_finite() {
                                    continue;
                                }
                                crate::overlays::paint_dashed_hline(
                                    window,
                                    plot_left,
                                    plot_left + plot_width,
                                    y,
                                    1.0,
                                    5.0,
                                    4.0,
                                    color,
                                );
                                crate::extra_studies::paint_axis_tag(
                                    window,
                                    cx,
                                    plot_left + plot_width,
                                    y,
                                    PRICE_AXIS_WIDTH,
                                    format!("{} {}", label, format_price(price)).into(),
                                    ROW_ALT,
                                    color,
                                    TEXT,
                                );
                            }
                            if day.ph_high.is_finite() && day.ph_low.is_finite() {
                                let y0 = scale.price_to_y(day.ph_high);
                                let y1 = scale.price_to_y(day.ph_low);
                                if y0.is_finite() && y1.is_finite() {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(px(plot_left), px(y0.min(y1))),
                                            size(px(plot_width), px((y1 - y0).abs().max(1.0))),
                                        ),
                                        with_alpha(color, 0.08),
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            // Paint every visible instance, keeping the drawing scale tied to the same price area.
            let price_bottom = plot_top + price_area_h;
            if let Some(profile) = volume_profile_for_canvas.as_ref() {
                paint_volume_profile(
                    window,
                    cx,
                    profile,
                    plot_left,
                    plot_top,
                    plot_width,
                    price_bottom,
                    |v| scale.price_to_y(v),
                );
            }
            if let Some(res) = session_vwap_data.as_ref() {
                let s_keys = res
                    .session_keys
                    .get(visible_range_for_vwap.clone())
                    .unwrap_or(&[]);
                if show_vwap_envelope_for_canvas {
                    let u2 = res
                        .upper_2
                        .get(visible_range_for_vwap.clone())
                        .unwrap_or(&[]);
                    let l2 = res
                        .lower_2
                        .get(visible_range_for_vwap.clone())
                        .unwrap_or(&[]);
                    let u1 = res
                        .upper_1
                        .get(visible_range_for_vwap.clone())
                        .unwrap_or(&[]);
                    let l1 = res
                        .lower_1
                        .get(visible_range_for_vwap.clone())
                        .unwrap_or(&[]);
                    paint_session_series_line(
                        window,
                        u2,
                        s_keys,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.0,
                        with_alpha(WARN_FG, 0.42),
                        true,
                        |v| scale.price_to_y(v),
                    );
                    paint_session_series_line(
                        window,
                        l2,
                        s_keys,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.0,
                        with_alpha(WARN_FG, 0.42),
                        true,
                        |v| scale.price_to_y(v),
                    );
                    paint_session_series_line(
                        window,
                        u1,
                        s_keys,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.0,
                        with_alpha(WARN_FG, 0.68),
                        true,
                        |v| scale.price_to_y(v),
                    );
                    paint_session_series_line(
                        window,
                        l1,
                        s_keys,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.0,
                        with_alpha(WARN_FG, 0.68),
                        true,
                        |v| scale.price_to_y(v),
                    );
                }
                if show_session_vwap_for_canvas {
                    let vwap_vals = res
                        .vwap
                        .get(visible_range_for_vwap.clone())
                        .unwrap_or(&[]);
                    paint_session_series_line(
                        window,
                        vwap_vals,
                        s_keys,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.75,
                        WARN_FG,
                        false,
                        |v| scale.price_to_y(v),
                    );
                }
                // Compact top-left label indicating VWAP vs TWAP fallback and active anchor.
                let kind = if res.is_twap_fallback { "TWAP" } else { "VWAP" };
                let suffix = if show_vwap_envelope_for_canvas {
                    " ±1σ/±2σ"
                } else {
                    ""
                };
                let label = SharedString::from(format!(
                    "{kind} ({}){suffix}",
                    res.anchor.label()
                ));
                let run = TextRun {
                    len: label.len(),
                    font: font("sans-serif"),
                    color: WARN_FG.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window
                    .text_system()
                    .shape_line(label, px(9.5), &[run], None);
                let _ = shaped.paint(
                    point(px(plot_left + 6.0), px(plot_top + 4.0)),
                    px(f32::from(shaped.width) + 4.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            for (inst, series) in &visible_indicator_series {
                let color = c(inst.color_hex);
                match inst.kind {
                    IndicatorType::Atr { .. } => {}
                    IndicatorType::Macd { .. } => {}
                    IndicatorType::Bollinger { .. } => {
                        let Some((_, bands)) =
                            indicator_data.bands.iter().find(|(id, _)| *id == inst.id)
                        else {
                            continue;
                        };
                        let upper = bands
                            .upper
                            .get(visible_range_for_canvas.clone())
                            .unwrap_or(&[]);
                        let lower = bands
                            .lower
                            .get(visible_range_for_canvas.clone())
                            .unwrap_or(&[]);
                        let middle = bands
                            .middle
                            .get(visible_range_for_canvas.clone())
                            .unwrap_or(&[]);
                        paint_series_line(
                            window,
                            upper,
                            plot_left,
                            slot_w,
                            plot_top,
                            price_bottom,
                            1.0,
                            with_alpha(color, 0.72),
                            |v| scale.price_to_y(v),
                        );
                        paint_series_line(
                            window,
                            lower,
                            plot_left,
                            slot_w,
                            plot_top,
                            price_bottom,
                            1.0,
                            with_alpha(color, 0.72),
                            |v| scale.price_to_y(v),
                        );
                        paint_series_line(
                            window,
                            middle,
                            plot_left,
                            slot_w,
                            plot_top,
                            price_bottom,
                            1.0,
                            with_alpha(MUTED, 0.75),
                            |v| scale.price_to_y(v),
                        );
                    }
                    IndicatorType::Rsi { .. } => {
                        let rsi_bottom = plot_top + plot_height
                            - macdv_area_h
                            - macdv_gap
                            - macd_area_h
                            - macd_gap;
                        let rsi_top = rsi_bottom - rsi_area_h;
                        paint_series_line(
                            window,
                            series,
                            plot_left,
                            slot_w,
                            rsi_top,
                            rsi_bottom,
                            1.5,
                            color,
                            |v| rsi_bottom - (v.clamp(0.0, 100.0) as f32 / 100.0) * rsi_area_h,
                        );
                    }
                    _ => paint_series_line(
                        window,
                        series,
                        plot_left,
                        slot_w,
                        plot_top,
                        price_bottom,
                        1.5,
                        color,
                        |v| scale.price_to_y(v),
                    ),
                }
            }

            if has_rsi {
                // Multiple RSI instances share this single oscillator sub-pane.
                let rsi_bottom = plot_top + plot_height
                    - macdv_area_h
                    - macdv_gap
                    - macd_area_h
                    - macd_gap;
                let rsi_top = rsi_bottom - rsi_area_h;
                let rsi_to_y =
                    |value: f64| rsi_bottom - (value.clamp(0.0, 100.0) as f32 / 100.0) * rsi_area_h;
                let rsi_color = c(0xf472b6);
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_left), px(rsi_top - 4.0)),
                        size(px(plot_width), px(1.0)),
                    ),
                    AXIS_LINE_COLOR,
                ));
                let ref_color = Rgba {
                    r: rsi_color.r,
                    g: rsi_color.g,
                    b: rsi_color.b,
                    a: 0.35,
                };
                for value in [70.0, 30.0] {
                    crate::overlays::paint_dashed_hline(
                        window,
                        plot_left,
                        plot_left + plot_width,
                        rsi_to_y(value),
                        1.0,
                        4.0,
                        4.0,
                        ref_color,
                    );
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_left), px(rsi_to_y(50.0))),
                        size(px(plot_width), px(1.0)),
                    ),
                    GRID_COLOR,
                ));
                for (label, value) in [("70", 70.0), ("30", 30.0)] {
                    let text = SharedString::from(label);
                    let run = TextRun {
                        len: text.len(),
                        font: font("sans-serif"),
                        color: MUTED.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(text, px(9.5), &[run], None);
                    let _ = line.paint(
                        point(px(plot_left + plot_width + 6.0), px(rsi_to_y(value) - 6.0)),
                        px(12.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                let mut label_x = plot_left + 4.0;
                for (inst, values) in visible_indicator_series
                    .iter()
                    .filter(|(inst, _)| matches!(inst.kind, IndicatorType::Rsi { .. }))
                {
                    if let IndicatorType::Rsi { period } = inst.kind {
                        let latest = values.iter().rev().find_map(|value| *value);
                        let value = latest
                            .map(|value| format!("{value:.1}"))
                            .unwrap_or_else(|| "—".to_string());
                        let text = SharedString::from(format!("RSI({period}) {value}"));
                        let run = TextRun {
                            len: text.len(),
                            font: font("sans-serif"),
                            color: c(inst.color_hex).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(text, px(9.5), &[run], None);
                        let _ = line.paint(
                            point(px(label_x), px(rsi_top + 1.0)),
                            px(12.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        label_x += 82.0;
                    }
                }
            }

            if has_macd {
                let bottom = plot_top + plot_height - macdv_area_h - macdv_gap;
                let top = bottom - macd_area_h;
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_left), px(top - 4.0)),
                        size(px(plot_width), px(1.0)),
                    ),
                    AXIS_LINE_COLOR,
                ));
                let mut label_x = plot_left + 4.0;
                let mid = (top + bottom) * 0.5;
                crate::overlays::paint_dashed_hline(
                    window,
                    plot_left,
                    plot_left + plot_width,
                    mid,
                    1.0,
                    4.0,
                    4.0,
                    with_alpha(MUTED, 0.65),
                );
                for (inst, _) in visible_indicator_series
                    .iter()
                    .filter(|(i, _)| matches!(i.kind, IndicatorType::Macd { .. }))
                {
                    let IndicatorType::Macd {
                        fast,
                        slow,
                        signal,
                        variant,
                    } = inst.kind
                    else {
                        continue;
                    };
                    let Some((_, result)) =
                        indicator_data.macd.iter().find(|(id, _)| *id == inst.id)
                    else {
                        continue;
                    };
                    let macd_line = result
                        .macd
                        .get(visible_range_for_canvas.clone())
                        .unwrap_or(&[]);
                    let signal_line = result
                        .signal
                        .get(visible_range_for_canvas.clone())
                        .unwrap_or(&[]);
                    let histogram = result
                        .histogram
                        .get(visible_range_for_canvas.clone())
                        .unwrap_or(&[]);
                    let maxv = macd_line
                        .iter()
                        .chain(signal_line.iter())
                        .chain(histogram.iter())
                        .flatten()
                        .filter(|v| v.is_finite())
                        .map(|v| v.abs())
                        .fold(0.0_f64, f64::max)
                        .max(1e-9);
                    let y = |v: f64| mid - (v / maxv) as f32 * (macd_area_h * 0.42);
                    for (idx, h) in histogram.iter().enumerate() {
                        if let Some(h) = h.filter(|x| x.is_finite()) {
                            let x = plot_left + (idx as f32 + 0.18) * slot_w;
                            let yy = y(h);
                            let bar = Bounds::new(
                                point(px(x), px(yy.min(mid))),
                                size(px((slot_w * 0.64).max(1.0)), px((yy - mid).abs().max(1.0))),
                            );
                            window.paint_quad(fill(
                                bar,
                                if h >= 0.0 { c(0x34d399) } else { c(0xfb7185) },
                            ));
                        }
                    }
                    paint_series_line(
                        window,
                        macd_line,
                        plot_left,
                        slot_w,
                        top,
                        bottom,
                        1.4,
                        c(inst.color_hex),
                        y,
                    );
                    paint_series_line(
                        window,
                        signal_line,
                        plot_left,
                        slot_w,
                        top,
                        bottom,
                        1.1,
                        c(0xfbbf24),
                        y,
                    );
                    let latest = macd_line
                        .iter()
                        .rev()
                        .find_map(|v| *v)
                        .filter(|v| v.is_finite())
                        .map(|v| format!("{v:.3}"))
                        .unwrap_or_else(|| "—".to_string());
                    let kind = match variant {
                        MacdVariant::ClassicEma => "Classic",
                        MacdVariant::ZeroLagDema => "Zero-Lag",
                        MacdVariant::Sma => "SMA",
                    };
                    let msg = SharedString::from(format!(
                        "MACD({fast},{slow},{signal} · {kind}) {latest}"
                    ));
                    let run = TextRun {
                        len: msg.len(),
                        font: font("sans-serif"),
                        color: c(inst.color_hex).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(msg, px(9.5), &[run], None);
                    let label_width = f32::from(line.width());
                    let _ = line.paint(
                        point(px(label_x), px(top + 1.0)),
                        px(12.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    label_x += label_width + 12.0;
                }
            }

            if let Some(ref macdv_series) = macdv_for_canvas {
                let bottom = plot_top + plot_height;
                let top = bottom - macdv_area_h;
                crate::macdv_pane::paint_macdv_pane(
                    window,
                    cx,
                    macdv_series,
                    &visible_range_for_canvas,
                    plot_left,
                    plot_width,
                    top,
                    bottom,
                    slot_w,
                );
            }

            // Bottom time axis labels
            paint_time_axis(
                window,
                cx,
                &visible_bars,
                tf,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
                slot_w,
            );

            // HTF Drill-down reference band (behind candles) and surrounding vertical boundary demarkers
            if let Some(ref d) = drill_for_canvas {
                let selected_band = band_x_span(
                    &visible_bars,
                    d.source_open_ts,
                    d.source_close_ts,
                    plot_left,
                    plot_width,
                );
                if d.show_demarkers {
                    let plot_right = plot_left + plot_width;
                    let demarkers = htf_boundary_demarkers(
                        &visible_bars,
                        d.source_tf,
                        d.source_open_ts,
                        d.source_close_ts,
                        plot_left,
                        plot_width,
                    );
                    let mut last_label_right = f32::NEG_INFINITY;
                    let label_y = plot_top + 4.0;
                    for dm in demarkers {
                        for yy in (plot_top as i32..(plot_top + price_area_h) as i32).step_by(10) {
                            let seg_h =
                                4.0_f32.min(plot_top + price_area_h - yy as f32).max(1.0);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(px(dm.x), px(yy as f32)),
                                    size(px(1.0), px(seg_h)),
                                ),
                                with_alpha(MUTED, 0.28),
                            ));
                        }
                        let label_shared =
                            SharedString::from(format_demarker_label(dm.bucket_ts, d.source_tf));
                        let run = TextRun {
                            len: label_shared.len(),
                            font: font("sans-serif"),
                            color: with_alpha(MUTED, 0.72).into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window
                            .text_system()
                            .shape_line(label_shared, px(9.5), &[run], None);
                        let lw = f32::from(shaped.width());
                        let lx = dm.x + 4.0;
                        let lr = lx + lw;
                        let overlaps_selected = selected_band.is_some_and(|(bl, br, _)| {
                            lr + 2.0 > bl - 2.0 && lx - 2.0 < br + 2.0
                        });
                        if !overlaps_selected
                            && lx > last_label_right + 6.0
                            && lr < plot_right - 4.0
                        {
                            let _ = shaped.paint(
                                point(px(lx), px(label_y)),
                                px(11.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            last_label_right = lr;
                        }
                    }
                }
                if let Some((band_left, band_right, _)) = selected_band {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(band_left), px(plot_top)),
                            size(px((band_right - band_left).max(1.0)), px(price_area_h)),
                        ),
                        with_alpha(ACCENT, 0.08),
                    ));
                    for edge_x in [band_left, band_right] {
                        for yy in (plot_top as i32..(plot_top + price_area_h) as i32).step_by(9) {
                            let seg_h = 5.0_f32.min(plot_top + price_area_h - yy as f32).max(1.0);
                            window.paint_quad(fill(
                                Bounds::new(point(px(edge_x), px(yy as f32)), size(px(1.0), px(seg_h))),
                                with_alpha(ACCENT, 0.45),
                            ));
                        }
                    }
                }
            }

            // Drill mode candle hover highlight (subtle vertical column)
            if drawings_for_canvas.tool == DrawingTool::Drill && can_drill_from(tf) {
                if let Some(vi) = hovered_vis_idx {
                    if vi < n {
                        let col_x = plot_left + vi as f32 * slot_w;
                        window.paint_quad(fill(
                            Bounds::new(
                                point(px(col_x), px(plot_top)),
                                size(px(slot_w.max(2.0)), px(price_area_h)),
                            ),
                            with_alpha(ACCENT, 0.14),
                        ));
                    }
                }
            }

            // Last-price marker on right axis
            paint_last_price_marker(window, cx, &visible_bars, &scale, plot_left, plot_width);

            // HTF Drill-down projected High/Low rays, labels, and right-axis tags
            if let Some(ref d) = drill_for_canvas {
                if let Some((ray_start_x, ray_end_x)) = drill_ray_span {
                    let plot_right = plot_left + plot_width;
                    let badge = timeframe_badge(d.source_tf);
                    let rays = [
                        (
                            d.high,
                            UP_FG,
                            UP_BG,
                            format!("{badge} High · {}", format_price(d.high)),
                            format!("{badge} H"),
                            -14.0_f32,
                        ),
                        (
                            d.low,
                            DOWN_FG,
                            DOWN_BG,
                            format!("{badge} Low · {}", format_price(d.low)),
                            format!("{badge} L"),
                            4.0_f32,
                        ),
                    ];
                    for (price, color, bg, label_text, tag_text, label_dy) in rays {
                        if !price.is_finite() {
                            continue;
                        }
                        let y = scale.price_to_y(price);
                        if y < plot_top - 4.0 || y > plot_top + price_area_h + 4.0 {
                            continue;
                        }
                        let mut xx = ray_start_x;
                        while xx < ray_end_x {
                            let seg_w = 6.0_f32.min(ray_end_x - xx);
                            window.paint_quad(fill(
                                Bounds::new(point(px(xx), px(y)), size(px(seg_w), px(1.25))),
                                with_alpha(color, 0.90),
                            ));
                            xx += 10.0;
                        }
                        let label_shared = SharedString::from(label_text);
                        let run = TextRun {
                            len: label_shared.len(),
                            font: font("sans-serif"),
                            color: color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window
                            .text_system()
                            .shape_line(label_shared, px(10.0), &[run], None);
                        let lw = f32::from(shaped.width());
                        let lx = (ray_start_x + 6.0).min((plot_right - lw - 8.0).max(plot_left + 4.0));
                        let ly = (y + label_dy).clamp(plot_top + 2.0, plot_top + price_area_h - 14.0);
                        window.paint_quad(fill(
                            Bounds::new(point(px(lx - 4.0), px(ly - 1.0)), size(px(lw + 8.0), px(13.0))),
                            with_alpha(CARD, 0.88),
                        ));
                        let _ = shaped.paint(
                            point(px(lx), px(ly)),
                            px(12.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        crate::extra_studies::paint_axis_tag(
                            window,
                            cx,
                            plot_right,
                            y,
                            PRICE_AXIS_WIDTH,
                            tag_text.into(),
                            bg,
                            color,
                            color,
                        );
                    }
                }
            }

            // Drill mode compact hover tooltip pill
            if drawings_for_canvas.tool == DrawingTool::Drill && can_drill_from(tf) {
                if let Some(vi) = hovered_vis_idx {
                    if let Some(bar) = visible_bars.get(vi) {
                        let tip = SharedString::from(format_drill_tooltip(
                            tf,
                            Timeframe::M5,
                            bar.timestamp,
                        ));
                        let run = TextRun {
                            len: tip.len(),
                            font: font("sans-serif"),
                            color: TEXT.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window
                            .text_system()
                            .shape_line(tip, px(10.5), &[run], None);
                        let tw = f32::from(shaped.width());
                        let col_center = plot_left + (vi as f32 + 0.5) * slot_w;
                        let pill_w = tw + 14.0;
                        let pill_x = (col_center - pill_w / 2.0)
                            .clamp(plot_left + 4.0, (plot_left + plot_width - pill_w - 4.0).max(plot_left + 4.0));
                        let pill_y = (hover_y.unwrap_or(plot_top + 28.0) - 28.0)
                            .clamp(plot_top + 4.0, (plot_top + price_area_h - 24.0).max(plot_top + 4.0));
                        window.paint_quad(fill(
                            Bounds::new(point(px(pill_x), px(pill_y)), size(px(pill_w), px(20.0))),
                            with_alpha(CARD, 0.94),
                        ));
                        window.paint_quad(fill(
                            Bounds::new(point(px(pill_x), px(pill_y)), size(px(2.0), px(20.0))),
                            ACCENT,
                        ));
                        let _ = shaped.paint(
                            point(px(pill_x + 8.0), px(pill_y + 4.0)),
                            px(13.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }

            // Interactive crosshair
            paint_crosshair(
                window,
                cx,
                hovered_vis_idx,
                hover_y,
                &scale,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
                price_area_h,
                n,
            );
        },
    )
    .size_full();

    let interactive_canvas = div()
        .id("chart-canvas-wrap")
        .flex_1()
        .min_h(px(260.0))
        .overflow_hidden()
        .cursor_crosshair()
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            on_pointer_move(this, ev.position, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                on_pointer_down(this, ev.position, ev.modifiers.shift, ev.modifiers.alt, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                on_pointer_up(this, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                on_middle_down(this, ev.position, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                on_middle_up(this, cx);
            }),
        )
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
            let delta = f32::from(ev.delta.pixel_delta(px(18.0)).y);
            on_scroll_zoom(this, delta, cx);
        }))
        .child(chart_canvas);

    let active_drawing = state.drawings.active(symbol);
    let drill_enabled = can_drill_from(tf);
    let drawing_strip = [
        (DrawingTool::None, "Cursor"),
        (DrawingTool::Drill, "Drill"),
        (DrawingTool::Box, "Box"),
        (DrawingTool::Trendline, "Trend"),
        (DrawingTool::VLine, "VLine"),
        (DrawingTool::HLine, "HLine"),
        (DrawingTool::Measure, "Ruler"),
    ]
    .into_iter()
    .fold(
        div()
            .w(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .p_1()
            .bg(ROW_ALT)
            .border_r_1()
            .border_color(BORDER),
        |col, (tool, label)| {
            let is_drill = tool == DrawingTool::Drill;
            let is_ruler = tool == DrawingTool::Measure;
            let disabled = is_drill && !drill_enabled;
            let is_active = if is_ruler {
                state.ruler_mode
            } else {
                !state.ruler_mode && active_drawing.tool == tool && !disabled
            };
            let cb = on_drawing_tool.clone();
            let tip_text = if disabled {
                "Drill (switch to 15m+)"
            } else if is_drill {
                "Drill candle to 5m (or Shift+Click)"
            } else if is_ruler {
                "Ruler — drag, Alt+Drag, or Middle-Drag (Esc to exit)"
            } else {
                label
            };
            let mut btn = div()
                .id(format!("drawing-strip-{label}"))
                .w(px(32.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(if is_active { ACCENT } else { ROW_ALT })
                .tooltip(move |_, cx| cx.new(|_| DrawingTooltip(tip_text)).into())
                .child(drawing_rail_icon(tool));
            if is_drill || is_ruler {
                btn = btn.py(px(3.)).child(
                    div()
                        .text_size(px(8.5))
                        .text_color(if disabled {
                            c(0x50596b)
                        } else if is_active {
                            ACCENT_DARK
                        } else {
                            MUTED
                        })
                        .child(if is_ruler { "Ruler" } else { "Drill" }),
                );
            } else {
                btn = btn.h(px(30.));
            }
            if disabled {
                btn = btn.opacity(0.45).cursor_default();
            } else {
                btn = btn
                    .cursor_pointer()
                    .hover(|e| e.bg(CARD))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| cb(this, tool, cx)));
            }
            col.child(btn)
        },
    );
    let undo_enabled = state.drawings.can_undo(symbol);
    let redo_enabled = state.drawings.can_redo(symbol);
    let undo_cb = on_drawing_edit.clone();
    let redo_cb = on_drawing_edit.clone();
    let drawing_strip = drawing_strip
        .child(div().w(px(24.)).h(px(1.)).my_1().bg(BORDER))
        .child({
            let mut btn = div()
                .id("drawing-undo")
                .w(px(32.))
                .py(px(3.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(ROW_ALT)
                .tooltip(|_, cx| cx.new(|_| DrawingTooltip("Undo (Ctrl+Z)")).into())
                .child(drawing_action_icon(
                    0,
                    if undo_enabled { TEXT } else { MUTED },
                ))
                .child(
                    div()
                        .text_size(px(8.5))
                        .text_color(MUTED)
                        .child("Undo"),
                );
            if undo_enabled {
                btn = btn
                    .cursor_pointer()
                    .hover(|e| e.bg(CARD))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        undo_cb(this, DrawingAction::Undo, cx)
                    }));
            } else {
                btn = btn.opacity(0.45).cursor_default();
            }
            btn
        })
        .child({
            let mut btn = div()
                .id("drawing-redo")
                .w(px(32.))
                .py(px(3.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(ROW_ALT)
                .tooltip(|_, cx| cx.new(|_| DrawingTooltip("Redo (Ctrl+Shift+Z)")).into())
                .child(drawing_action_icon(
                    1,
                    if redo_enabled { TEXT } else { MUTED },
                ))
                .child(
                    div()
                        .text_size(px(8.5))
                        .text_color(MUTED)
                        .child("Redo"),
                );
            if redo_enabled {
                btn = btn
                    .cursor_pointer()
                    .hover(|e| e.bg(CARD))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        redo_cb(this, DrawingAction::Redo, cx)
                    }));
            } else {
                btn = btn.opacity(0.45).cursor_default();
            }
            btn
        })
        .child({
            let enabled = active_drawing.selected.is_some();
            let del = on_delete_selected.clone();
            div()
                .id("drawing-delete")
                .w(px(32.))
                .py(px(3.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .bg(ROW_ALT)
                .hover(|e| e.bg(CARD))
                .tooltip(|_, cx| cx.new(|_| DrawingTooltip("Delete selected drawing")).into())
                .child(drawing_action_icon(
                    2,
                    if enabled { TEXT } else { c(0x50596b) },
                ))
                .child(
                    div()
                        .text_size(px(8.5))
                        .text_color(if enabled { MUTED } else { c(0x50596b) })
                        .child("Del"),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if enabled {
                        del(this, cx);
                    }
                }))
        })
        .child({
            let clear_tip: SharedString = format!("Clear all drawings on {symbol}").into();
            div()
                .id("drawing-clear")
                .w(px(32.))
                .py(px(3.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .bg(ROW_ALT)
                .hover(|e| e.bg(DOWN_BG))
                .tooltip(move |_, cx| {
                    let tip = clear_tip.clone();
                    cx.new(|_| OwnedTooltip(tip)).into()
                })
                .child(drawing_action_icon(3, DOWN_FG))
                .child(div().text_size(px(8.5)).text_color(DOWN_FG).child("Clear"))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    on_drawing_edit(this, DrawingAction::Clear, cx)
                }))
        });

    // Bottom status / sync banner (hidden when idle so it takes zero vertical space)
    let status_line: Option<Div> = if let Some(banner) = state.sync_banner.as_ref() {
        match banner.kind {
            SyncBannerKind::Success => {
                let opacity = banner
                    .started_at
                    .map(|t| sync_banner_opacity(t.elapsed().as_secs_f32()))
                    .unwrap_or(1.0);
                if opacity > 0.0 {
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_3()
                            .py_1p5()
                            .border_t_1()
                            .border_color(UP_FG.opacity(0.35))
                            .bg(UP_BG)
                            .opacity(opacity)
                            .text_xs()
                            .text_color(UP_FG)
                            .child(banner.message.clone()),
                    )
                } else {
                    None
                }
            }
            SyncBannerKind::Error => Some(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(DOWN_FG.opacity(0.35))
                    .bg(DOWN_BG)
                    .text_xs()
                    .text_color(DOWN_FG)
                    .child(div().flex_1().child(banner.message.clone()))
                    .child(
                        div()
                            .id("chart-sync-banner-dismiss")
                            .px_1p5()
                            .py(px(1.))
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(DOWN_FG.opacity(0.85))
                            .hover(|s| s.bg(DOWN_FG.opacity(0.15)).text_color(DOWN_FG))
                            .child("×")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                on_dismiss_banner(this, cx);
                            })),
                    ),
            ),
        }
    } else if state.is_error || state.status_message.is_some() || state.source == DataSource::OfflineFixture {
        let status_text = state.status_message.clone().unwrap_or_else(|| {
            format!(
                "{} bars loaded · {} · Scroll to zoom, drag or ‹/› to pan",
                state.bars.len(),
                badge_label
            )
        });
        let status_color = if state.is_error {
            DOWN_FG
        } else if state.source == DataSource::OfflineFixture {
            WARN_FG
        } else {
            MUTED
        };
        let status_bg = if state.is_error { DOWN_BG } else { ROW_ALT };
        let mut bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_t_1()
            .border_color(BORDER)
            .bg(status_bg)
            .text_xs()
            .text_color(status_color)
            .child(div().flex_1().child(status_text));
        if state.is_error {
            bar = bar.child(
                div()
                    .id("chart-status-error-dismiss")
                    .px_1p5()
                    .py(px(1.))
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(DOWN_FG.opacity(0.85))
                    .hover(|s| s.bg(DOWN_FG.opacity(0.15)).text_color(DOWN_FG))
                    .child("×")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        on_dismiss_banner(this, cx);
                    })),
            );
        }
        Some(bar)
    } else {
        None
    };

    let drill_breadcrumb = state
        .drill_context
        .as_ref()
        .filter(|d| d.matches_chart(symbol, tf))
        .map(|d| {
            let src_badge = timeframe_badge(d.source_tf);
            let range_text = d.range_label();
            let pinned = d.pinned;
            let show_demarkers = d.show_demarkers;
            let back_cb = on_drill_action.clone();
            let toggle_demarkers_cb = on_drill_action.clone();
            let pin_cb = on_drill_action.clone();
            let clear_cb = on_drill_action.clone();

            let mut tf_pills = div().flex().items_center().gap_1();
            for &ltf in lower_timeframes(d.source_tf) {
                let active = tf == ltf;
                let sw_cb = on_drill_action.clone();
                tf_pills = tf_pills.child(
                    div()
                        .id(format!("drill-tf-{}", timeframe_label(ltf)))
                        .px_2()
                        .py(px(2.))
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
                        .bg(if active { ACCENT } else { CARD })
                        .text_color(if active { ACCENT_DARK } else { MUTED })
                        .border_1()
                        .border_color(if active { ACCENT } else { BORDER })
                        .hover(|e| e.text_color(TEXT))
                        .child(timeframe_label(ltf))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            sw_cb(this, DrillAction::SwitchTf(ltf), cx);
                        })),
                );
            }

            let boundaries_btn = div()
                .id("drill-boundaries-toggle")
                .px_2()
                .py(px(2.))
                .rounded_sm()
                .text_xs()
                .cursor_pointer()
                .border_1()
                .border_color(if show_demarkers {
                    with_alpha(ACCENT, 0.45)
                } else {
                    BORDER
                })
                .bg(if show_demarkers {
                    with_alpha(ACCENT, 0.16)
                } else {
                    CARD
                })
                .text_color(if show_demarkers { ACCENT } else { MUTED })
                .hover(|e| e.text_color(TEXT))
                .child("Boundaries")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    toggle_demarkers_cb(this, DrillAction::ToggleDemarkers, cx);
                }));

            let mut pin_btn = div()
                .id("drill-pin-hl")
                .px_2()
                .py(px(2.))
                .rounded_sm()
                .text_xs()
                .border_1()
                .border_color(if pinned { UP_FG } else { BORDER })
                .bg(if pinned { UP_BG } else { CARD })
                .text_color(if pinned { UP_FG } else { TEXT })
                .child(if pinned { "Pinned H/L" } else { "Pin H/L" });
            if !pinned {
                pin_btn = pin_btn
                    .cursor_pointer()
                    .hover(|e| e.border_color(ACCENT))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        pin_cb(this, DrillAction::PinHL, cx);
                    }));
            }

            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1p5()
                .bg(ROW_ALT)
                .border_b_1()
                .border_color(BORDER)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("drill-back-btn")
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .bg(with_alpha(ACCENT, 0.16))
                                .text_color(ACCENT)
                                .border_1()
                                .border_color(with_alpha(ACCENT, 0.45))
                                .hover(|e| e.bg(with_alpha(ACCENT, 0.25)))
                                .child(format!("← Back to {src_badge}"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    back_cb(this, DrillAction::Back, cx);
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(MUTED)
                                .child(format!("Viewing {src_badge} bar · {range_text}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(tf_pills)
                        .child(boundaries_btn)
                        .child(pin_btn)
                        .child(
                            div()
                                .id("drill-clear-btn")
                                .px_1p5()
                                .py(px(2.))
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .text_color(MUTED)
                                .hover(|e| e.bg(CARD).text_color(TEXT))
                                .child("✕")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    clear_cb(this, DrillAction::Clear, cx);
                                })),
                        ),
                )
        });

    div()
        .relative()
        .flex_1()
        .flex()
        .flex_col()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(header)
        .when_some(symbol_chips, |el, menu| {
            el.child(deferred(menu).with_priority(1))
        })
        .child(hud)
        .child(legend)
        .when_some(drill_breadcrumb, |el, bar| el.child(bar))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_row()
                .child(drawing_strip)
                .child(interactive_canvas),
        )
        .when_some(status_line, |el, bar| el.child(bar))
}

// -------------------------------------------- shared stateless painters ---

fn paint_plot_frame(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    plot_left: f32,
    plot_top: f32,
    plot_width: f32,
    plot_height: f32,
) {
    let bx = f32::from(bounds.origin.x);
    let by = f32::from(bounds.origin.y);
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    window.paint_quad(fill(bounds, c(0x11151f)));
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_left + plot_width), px(by)),
            size(px(1.0), px(bh - TIME_AXIS_HEIGHT)),
        ),
        AXIS_LINE_COLOR,
    ));
    window.paint_quad(fill(
        Bounds::new(
            point(px(bx), px(plot_top + plot_height)),
            size(px(bw), px(1.0)),
        ),
        AXIS_LINE_COLOR,
    ));
}

fn paint_empty_message(
    window: &mut Window,
    cx: &mut App,
    message: &str,
    plot_left: f32,
    plot_top: f32,
    plot_height: f32,
) {
    let msg = SharedString::from(message.to_string());
    let run = TextRun {
        len: msg.len(),
        font: font("sans-serif"),
        color: MUTED.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(msg, px(13.0), &[run], None);
    let _ = line.paint(
        point(px(plot_left + 16.0), px(plot_top + plot_height * 0.45)),
        px(18.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint_price_grid_and_axis(
    window: &mut Window,
    cx: &mut App,
    scale: &PriceScale,
    plot_left: f32,
    plot_width: f32,
    tick_count: usize,
) {
    for tick in scale.ticks(tick_count) {
        let y = scale.price_to_y(tick);
        window.paint_quad(fill(
            Bounds::new(point(px(plot_left), px(y)), size(px(plot_width), px(1.0))),
            GRID_COLOR,
        ));
        let label = SharedString::from(format_price(tick));
        let run = TextRun {
            len: label.len(),
            font: font("sans-serif"),
            color: MUTED.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(label, px(11.0), &[run], None);
        let _ = line.paint(
            point(px(plot_left + plot_width + 6.0), px(y - 7.0)),
            px(14.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

fn paint_candlesticks(
    window: &mut Window,
    visible_bars: &[Bar],
    scale: &PriceScale,
    plot_left: f32,
    slot_w: f32,
    body_w: f32,
    wick_w: f32,
) {
    for (i, bar) in visible_bars.iter().enumerate() {
        let cx_pos = plot_left + (i as f32 + 0.5) * slot_w;
        let is_bull = bar.close >= bar.open;
        let color = if is_bull { BULL_COLOR } else { BEAR_COLOR };

        let y_high = scale.price_to_y(bar.high);
        let y_low = scale.price_to_y(bar.low);
        let wick_top = y_high.min(y_low);
        let wick_h = (y_low - y_high).abs().max(1.0);
        window.paint_quad(fill(
            Bounds::new(
                point(px(cx_pos - wick_w * 0.5), px(wick_top)),
                size(px(wick_w), px(wick_h)),
            ),
            color,
        ));

        let y_open = scale.price_to_y(bar.open);
        let y_close = scale.price_to_y(bar.close);
        let body_top = y_open.min(y_close);
        let body_h = (y_close - y_open).abs().max(1.0);
        window.paint_quad(fill(
            Bounds::new(
                point(px(cx_pos - body_w * 0.5), px(body_top)),
                size(px(body_w), px(body_h)),
            ),
            color,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_time_axis(
    window: &mut Window,
    cx: &mut App,
    visible_bars: &[Bar],
    tf: Timeframe,
    plot_left: f32,
    plot_top: f32,
    plot_width: f32,
    plot_height: f32,
    slot_w: f32,
) {
    let n = visible_bars.len();
    let label_step = (n / 6).max(1);
    let mut i = 0;
    while i < n {
        let cx_pos = plot_left + (i as f32 + 0.5) * slot_w;
        let text = SharedString::from(format_timestamp(visible_bars[i].timestamp, tf));
        let run = TextRun {
            len: text.len(),
            font: font("sans-serif"),
            color: MUTED.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, px(10.5), &[run], None);
        let tx = (cx_pos - 28.0).clamp(plot_left, plot_left + plot_width - 56.0);
        let _ = line.paint(
            point(px(tx), px(plot_top + plot_height + 4.0)),
            px(14.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
        i += label_step;
    }
}

fn paint_last_price_marker(
    window: &mut Window,
    cx: &mut App,
    visible_bars: &[Bar],
    scale: &PriceScale,
    plot_left: f32,
    plot_width: f32,
) {
    let Some(last) = visible_bars.last() else {
        return;
    };
    let y = scale.price_to_y(last.close);
    let lcolor = if last.close >= last.open {
        BULL_COLOR
    } else {
        BEAR_COLOR
    };
    window.paint_quad(fill(
        Bounds::new(
            point(px(plot_left + plot_width + 1.0), px(y - 8.0)),
            size(px(PRICE_AXIS_WIDTH - 2.0), px(16.0)),
        ),
        lcolor,
    ));
    let text = SharedString::from(format_price(last.close));
    let run = TextRun {
        len: text.len(),
        font: font("sans-serif"),
        color: ACCENT_DARK.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text, px(10.5), &[run], None);
    let _ = line.paint(
        point(px(plot_left + plot_width + 5.0), px(y - 6.5)),
        px(13.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_crosshair(
    window: &mut Window,
    cx: &mut App,
    hovered_vis_idx: Option<usize>,
    hover_y: Option<f32>,
    scale: &PriceScale,
    plot_left: f32,
    plot_top: f32,
    plot_width: f32,
    plot_height: f32,
    price_area_h: f32,
    n: usize,
) {
    let Some(vis_idx) = hovered_vis_idx else {
        return;
    };
    let cx_pos = slot_center_x(vis_idx, plot_left, plot_width, n);
    window.paint_quad(fill(
        Bounds::new(
            point(px(cx_pos), px(plot_top)),
            size(px(1.0), px(plot_height)),
        ),
        CROSSHAIR_COLOR,
    ));
    if let Some(hy) = hover_y {
        let clamped_y = hy.clamp(plot_top, plot_top + price_area_h);
        window.paint_quad(fill(
            Bounds::new(
                point(px(plot_left), px(clamped_y)),
                size(px(plot_width), px(1.0)),
            ),
            CROSSHAIR_COLOR,
        ));
        let p_text = SharedString::from(format_price(scale.y_to_price(clamped_y)));
        window.paint_quad(fill(
            Bounds::new(
                point(px(plot_left + plot_width + 1.0), px(clamped_y - 8.0)),
                size(px(PRICE_AXIS_WIDTH - 2.0), px(16.0)),
            ),
            c(0x3a4358),
        ));
        let run = TextRun {
            len: p_text.len(),
            font: font("sans-serif"),
            color: TEXT.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(p_text, px(10.5), &[run], None);
        let _ = line.paint(
            point(px(plot_left + plot_width + 5.0), px(clamped_y - 6.5)),
            px(13.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

// ----------------------------------------- read-only backtest viewer ---

pub struct ReadOnlyBacktestChartProps<'a> {
    pub ticker: &'a str,
    pub timeframe: Timeframe,
    pub bars: &'a [Bar],
    pub viewport: ChartViewport,
    pub hovered_bar_idx: Option<usize>,
    pub hover_y: Option<f32>,
    pub plot_geo: &'a Rc<Cell<Option<PlotGeometry>>>,
    pub chart_payload: Option<&'a bajang_core::quant_contract::ChartPayload>,
    pub show_quant_overlays: bool,
    pub loading: bool,
    pub is_error: bool,
    pub status_message: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
pub fn render_readonly_backtest_chart<V: 'static>(
    props: ReadOnlyBacktestChartProps<'_>,
    cx: &mut Context<V>,
    on_toggle_quant_overlays: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_zoom_in: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_zoom_out: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_pan_left: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_pan_right: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_reset: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_scroll_zoom: impl Fn(&mut V, f32, &mut Context<V>) + 'static,
    on_pointer_move: impl Fn(&mut V, Point<Pixels>, &mut Context<V>) + 'static,
    on_pointer_down: impl Fn(&mut V, Point<Pixels>, &mut Context<V>) + 'static,
    on_pointer_up: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> Div {
    let tf = props.timeframe;
    let total = props.bars.len();
    let range = props.viewport.visible_range(total);
    let visible_bars: Vec<Bar> = props.bars.get(range.clone()).unwrap_or(&[]).to_vec();
    let hovered_vis_idx = props.hovered_bar_idx.and_then(|idx| {
        if range.contains(&idx) {
            Some(idx - range.start)
        } else {
            None
        }
    });
    let hover_bar = props.hovered_bar_idx.and_then(|i| props.bars.get(i));
    let hud_text = match hover_bar {
        Some(b) => format!(
            "{}  O {}  H {}  L {}  C {}",
            format_timestamp(b.timestamp, tf),
            format_price(b.open),
            format_price(b.high),
            format_price(b.low),
            format_price(b.close),
        ),
        None => visible_bars
            .last()
            .map(|b| {
                format!(
                    "{}  O {}  H {}  L {}  C {}",
                    format_timestamp(b.timestamp, tf),
                    format_price(b.open),
                    format_price(b.high),
                    format_price(b.low),
                    format_price(b.close),
                )
            })
            .unwrap_or_default(),
    };

    let has_payload = props.chart_payload.is_some();
    let show_quant = props.show_quant_overlays;
    let quant_payload_for_canvas = if show_quant {
        props.chart_payload.cloned()
    } else {
        None
    };
    let hover_y = props.hover_y;
    let plot_geo_ref = Rc::clone(props.plot_geo);
    let empty_message = if props.loading {
        "Loading market bars…".to_string()
    } else if let Some(msg) = props.status_message {
        msg.to_string()
    } else {
        "No bars available for this backtest symbol.".to_string()
    };

    let toolbar_btn = |id: &'static str, label: &'static str| {
        div()
            .id(id)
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
            .child(label)
    };

    let toolbar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_1p5()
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
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(TEXT)
                        .child(props.ticker.to_string()),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(ROW_ALT)
                        .border_1()
                        .border_color(BORDER)
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child(timeframe_label(tf)),
                )
                .when(!hud_text.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(11.))
                            .text_color(MUTED)
                            .whitespace_nowrap()
                            .child(hud_text),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .when(has_payload, |el| {
                    el.child(
                        div()
                            .id("ro-chart-quant-overlays-pill")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .border_1()
                            .when(show_quant, |pill| {
                                pill.bg(CARD).border_color(ACCENT).text_color(ACCENT)
                            })
                            .when(!show_quant, |pill| {
                                pill.bg(ROW_ALT).border_color(BORDER).text_color(MUTED)
                            })
                            .child("◈ Quant Overlays")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                on_toggle_quant_overlays(this, cx);
                            })),
                    )
                })
                .child(
                    toolbar_btn("ro-chart-zoom-out", "−").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_zoom_out(this, cx)),
                    ),
                )
                .child(
                    toolbar_btn("ro-chart-zoom-in", "+").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_zoom_in(this, cx)),
                    ),
                )
                .child(
                    toolbar_btn("ro-chart-pan-left", "←").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_pan_left(this, cx)),
                    ),
                )
                .child(
                    toolbar_btn("ro-chart-pan-right", "→").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_pan_right(this, cx)),
                    ),
                )
                .child(
                    toolbar_btn("ro-chart-reset", "Fit").on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_reset(this, cx)),
                    ),
                ),
        );

    let chart_canvas = canvas(
        |_bounds, _window, _cx| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let bx = f32::from(bounds.origin.x);
            let by = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);

            let plot_left = bx + PAD_LEFT;
            let plot_top = by + PAD_TOP;
            let plot_width = (bw - PAD_LEFT - PRICE_AXIS_WIDTH).max(1.0);
            let plot_height = (bh - PAD_TOP - TIME_AXIS_HEIGHT).max(1.0);

            plot_geo_ref.set(Some(PlotGeometry {
                origin_x: plot_left,
                origin_y: plot_top,
                width: plot_width,
                height: plot_height,
            }));

            paint_plot_frame(
                window,
                bounds,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
            );

            if visible_bars.is_empty() {
                paint_empty_message(
                    window,
                    cx,
                    &empty_message,
                    plot_left,
                    plot_top,
                    plot_height,
                );
                return;
            }

            let visible_timestamps: Vec<i64> = visible_bars.iter().map(|b| b.timestamp).collect();
            let extra_levels = if show_quant {
                crate::quant_overlays::visible_payload_prices(
                    quant_payload_for_canvas.as_ref(),
                    true,
                    &visible_timestamps,
                )
            } else {
                Vec::new()
            };
            let scale = PriceScale::from_bars_with_levels(
                &visible_bars,
                &extra_levels,
                plot_top,
                plot_height,
            );
            let quant_draw_list = crate::quant_overlays::build_draw_list(
                quant_payload_for_canvas.as_ref(),
                show_quant,
                &visible_timestamps,
                crate::quant_overlays::QuantOverlayBounds {
                    plot_left,
                    plot_width,
                    plot_top,
                    plot_height,
                },
                |p| scale.price_to_y(p),
            );

            paint_price_grid_and_axis(window, cx, &scale, plot_left, plot_width, 5);

            let n = visible_bars.len();
            let slot_w = plot_width / n as f32;
            let body_w = (slot_w * 0.66).clamp(1.0, 18.0);
            let wick_w = if slot_w >= 4.0 { 1.25 } else { 1.0 };

            if !quant_draw_list.is_empty() {
                crate::quant_overlays::paint_quant_bands(
                    window,
                    cx,
                    &quant_draw_list,
                    plot_top,
                    plot_height,
                );
            }

            paint_candlesticks(
                window,
                &visible_bars,
                &scale,
                plot_left,
                slot_w,
                body_w,
                wick_w,
            );

            if !quant_draw_list.is_empty() {
                crate::quant_overlays::paint_quant_foreground(
                    window,
                    cx,
                    &quant_draw_list,
                    plot_left,
                    plot_width,
                    plot_top,
                    plot_height,
                );
            }

            paint_time_axis(
                window,
                cx,
                &visible_bars,
                tf,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
                slot_w,
            );
            paint_last_price_marker(window, cx, &visible_bars, &scale, plot_left, plot_width);
            paint_crosshair(
                window,
                cx,
                hovered_vis_idx,
                hover_y,
                &scale,
                plot_left,
                plot_top,
                plot_width,
                plot_height,
                plot_height,
                n,
            );
        },
    )
    .size_full();

    let interactive_canvas = div()
        .id("ro-backtest-canvas-wrap")
        .flex_1()
        .min_h(px(260.0))
        .overflow_hidden()
        .cursor_crosshair()
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            on_pointer_move(this, ev.position, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                on_pointer_down(this, ev.position, cx);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                on_pointer_up(this, cx);
            }),
        )
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
            let delta = f32::from(ev.delta.pixel_delta(px(18.0)).y);
            on_scroll_zoom(this, delta, cx);
        }))
        .child(chart_canvas);

    let status_line = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_1()
        .bg(CARD)
        .border_t_1()
        .border_color(BORDER)
        .text_size(px(11.))
        .text_color(if props.is_error { DOWN_FG } else { MUTED })
        .child(
            if props.loading {
                "Loading local Fortress bars…"
            } else {
                props.status_message.unwrap_or(
                    "Read-only backtest viewer · Drag to pan · Scroll to zoom · Manual Chart untouched",
                )
            }
            .to_string(),
        )
        .child(format!("{total} bars"));

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(toolbar)
        .child(interactive_canvas)
        .child(status_line)
}

// ------------------------------------------------------------------ tests ---

#[cfg(test)]
mod tests {
    use super::*;
    use bajang_core::studies::august_london_study;

    #[::core::prelude::v1::test]
    fn asian_range_uses_existing_intraday_timeframe_gate() {
        assert!(studies_allowed_for_tf(Timeframe::M5));
        assert!(studies_allowed_for_tf(Timeframe::M15));
        assert!(studies_allowed_for_tf(Timeframe::H1));
        assert!(!studies_allowed_for_tf(Timeframe::H4));
        assert!(!studies_allowed_for_tf(Timeframe::D1));
    }

    fn test_overlay(session: &'static str, start: usize, end: usize) -> crate::overlays::IbOverlay {
        crate::overlays::IbOverlay {
            date: "2026-01-01".into(),
            study_label: session,
            is_fixture: false,
            ib_start_idx: start,
            ib_end_idx: start + 1,
            session_end_idx: end,
            session_end_ts: 0,
            ib_high: 2.0,
            ib_low: 1.0,
            half_ext_up: 2.5,
            half_ext_down: 0.5,
            outcome: Outcome::SingleUp,
            reached_half_ib_ext: true,
            first_break_up_idx: None,
            first_break_down_idx: None,
        }
    }

    #[::core::prelude::v1::test]
    fn render_cache_hits_across_dropdown_toggles_and_invalidates_inputs() {
        let study = august_london_study();
        let mut chart = ChartState::new(&study);

        let overlay_first = cached_overlay_computation(&chart, Timeframe::M5, &[&study], true);
        chart.demarkers_open = !chart.demarkers_open;
        chart.indicators_open = !chart.indicators_open;
        let overlay_after_dropdown =
            cached_overlay_computation(&chart, Timeframe::M5, &[&study], true);
        assert!(Rc::ptr_eq(&overlay_first, &overlay_after_dropdown));

        let indicator_first = cached_indicator_data(&chart);
        chart.demarkers_open = !chart.demarkers_open;
        chart.indicators_open = !chart.indicators_open;
        let indicator_after_dropdown = cached_indicator_data(&chart);
        assert!(Rc::ptr_eq(&indicator_first, &indicator_after_dropdown));

        let gold_box_first = cached_gold_box_windows(&chart, Timeframe::M5);
        chart.demarkers_open = !chart.demarkers_open;
        let gold_box_after_dropdown = cached_gold_box_windows(&chart, Timeframe::M5);
        assert!(Rc::ptr_eq(&gold_box_first, &gold_box_after_dropdown));
        let gold_box_other_tf = cached_gold_box_windows(&chart, Timeframe::M15);
        assert!(!Rc::ptr_eq(&gold_box_first, &gold_box_other_tf));

        chart.raw_m5 = Some(vec![sample_bar(0, 10.0, 12.0, 9.0, 11.0, 1.0)]);
        let stretch_before_clear =
            cached_stretch_values(&chart, StretchSpec::WilliamsPriorDayRange { multiple: 0.5 });
        let breakout_before_clear = cached_chart_breakouts(
            &chart,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
            bajang_core::sessions::SessionPair::UsRth,
            BreakoutFilter::None,
        );
        let (bars_before_clear, raw_before_clear) = cached_bar_vectors(&chart);
        let extra_before_clear = cached_extra_data(&chart, ExtraStudy::InsideBars);
        assert!(Rc::ptr_eq(
            &bars_before_clear,
            &cached_bar_vectors(&chart).0
        ));
        assert!(Rc::ptr_eq(&raw_before_clear, &cached_bar_vectors(&chart).1));
        assert!(Rc::ptr_eq(
            &extra_before_clear,
            &cached_extra_data(&chart, ExtraStudy::InsideBars)
        ));

        chart.clear_raw_m5();
        assert!(chart.raw_m5.is_none());
        assert!(!Rc::ptr_eq(
            &stretch_before_clear,
            &cached_stretch_values(&chart, StretchSpec::WilliamsPriorDayRange { multiple: 0.5 })
        ));
        assert!(!Rc::ptr_eq(
            &breakout_before_clear,
            &cached_chart_breakouts(
                &chart,
                ReferenceAnchor::TodayOpen,
                StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
                bajang_core::sessions::SessionPair::UsRth,
                BreakoutFilter::None,
            )
        ));
        let (bars_after_clear, raw_after_clear) = cached_bar_vectors(&chart);
        assert!(!Rc::ptr_eq(&bars_before_clear, &bars_after_clear));
        assert!(!Rc::ptr_eq(&raw_before_clear, &raw_after_clear));
        assert!(!Rc::ptr_eq(
            &extra_before_clear,
            &cached_extra_data(&chart, ExtraStudy::InsideBars)
        ));

        let mut changed_study = study.clone();
        changed_study.cutoff_time = "09:30".into();
        let changed_overlay =
            cached_overlay_computation(&chart, Timeframe::M5, &[&changed_study], true);
        assert!(!Rc::ptr_eq(&overlay_first, &changed_overlay));

        chart.bars.push(sample_bar(1, 10.0, 11.0, 9.0, 10.5, 1.0));
        chart.data_revision = chart.data_revision.wrapping_add(1);
        let indicator_after_bars = cached_indicator_data(&chart);
        assert!(!Rc::ptr_eq(&indicator_first, &indicator_after_bars));

        chart.indicators.items.push(IndicatorInstance {
            id: 100,
            kind: IndicatorType::Ma {
                kind: MaKind::Sma,
                period: 10,
            },
            visible: true,
            color_hex: 0x38bdf8,
        });
        let indicator_after_parameters = cached_indicator_data(&chart);
        assert!(!Rc::ptr_eq(
            &indicator_after_bars,
            &indicator_after_parameters
        ));
    }

    #[::core::prelude::v1::test]
    fn latest_overlays_by_session_selects_enabled_latest_per_session() {
        let london_old = test_overlay("London", 1, 3);
        let london_latest = test_overlay("London", 4, 8);
        let ny_latest = test_overlay("New York", 3, 10);
        let overlays = vec![london_old, ny_latest, london_latest];

        let (london, ny) = latest_overlays_by_session(&overlays, true, false);
        assert_eq!(london.map(|overlay| overlay.ib_start_idx), Some(4));
        assert_eq!(ny, None);

        let (london, ny) = latest_overlays_by_session(&overlays, true, true);
        assert_eq!(london.map(|overlay| overlay.ib_start_idx), Some(4));
        assert_eq!(ny.map(|overlay| overlay.ib_start_idx), Some(3));

        let only_london = vec![test_overlay("London", 7, 9)];
        let (london, ny) = latest_overlays_by_session(&only_london, true, true);
        assert_eq!(london.map(|overlay| overlay.ib_start_idx), Some(7));
        assert_eq!(ny, None);
    }

    #[::core::prelude::v1::test]
    fn chart_defaults_to_fortress_symbols() {
        let presets = symbol_presets();
        assert!(presets.len() >= 11);
        assert_eq!(presets.len(), discover_fortress_assets(None).len());
        assert_eq!(presets[0].ticker, "XAUUSD");
        assert_eq!(
            presets[0].ticker,
            ChartState::new(&august_london_study()).active_symbol()
        );
        for legacy in ["GC=F", "SPY", "EURUSD=X", "AAPL"] {
            assert!(!presets.iter().any(|preset| preset.ticker == legacy));
        }
    }

    #[::core::prelude::v1::test]
    fn manual_chart_defaults_to_price_only() {
        let chart = ChartState::new(&august_london_study());
        assert!(!chart.show_daily_demarkers);
        assert!(!chart.show_weekly_demarkers);
        assert!(!chart.show_session_demarcators);
        assert!(!chart.overlay_toggles.session_box);
        assert!(!chart.overlay_toggles.ib_levels);
        assert!(!chart.overlay_toggles.break_markers);
        assert!(!chart.show_session_vwap);
        assert!(!chart.show_vwap_envelope);
        assert!(!chart.show_volume_profile);
        assert!(!chart.show_macdv);
        assert!(!chart.show_volume);
        assert_eq!(chart.vwap_anchor, VwapAnchor::Auto);
        assert!(chart.indicators.items.is_empty());
    }

    #[::core::prelude::v1::test]
    fn cached_timeframe_switch_invalidates_in_flight_fetch() {
        let study = august_london_study();
        let mut chart = ChartState::new(&study);
        chart.raw_m5 = Some(vec![
            sample_bar(0, 10.0, 12.0, 9.0, 11.0, 1.0),
            sample_bar(300, 11.0, 13.0, 10.0, 12.0, 2.0),
        ]);
        chart.fetch_gen = 7;
        chart.loading = true;

        assert!(chart.resample_cached(Timeframe::M15));
        assert_eq!(chart.fetch_gen, 8);
        assert!(!chart.loading);
        assert_eq!(chart.bars.len(), 1);
        assert_eq!(chart.bars[0].open, 10.0);
        assert_eq!(chart.bars[0].close, 12.0);
    }

    #[::core::prelude::v1::test]
    fn failed_fortress_fetch_clears_cached_raw_bars() {
        let study = august_london_study();
        let mut chart = ChartState::new(&study);
        chart.raw_m5 = Some(vec![sample_bar(0, 10.0, 12.0, 9.0, 11.0, 1.0)]);
        let (generation, _, _) = chart.begin_fetch();
        chart.apply_fetch_outcome(
            generation,
            FetchOutcome::Failed {
                message: "missing parquet".into(),
                rate_limited: false,
            },
            &study,
        );
        assert!(chart.raw_m5.is_none());
    }

    #[::core::prelude::v1::test]
    fn source_badge_label_reflects_source_and_volume() {
        assert_eq!(
            source_badge_label(DataSource::Fortress, true),
            "Fortress M5 · Vol"
        );
        assert_eq!(
            source_badge_label(DataSource::Fortress, false),
            "Fortress M5"
        );
        assert_eq!(
            source_badge_label(DataSource::Binance, true),
            "Binance M5 · Vol"
        );
        assert_eq!(
            source_badge_label(DataSource::Binance, false),
            "Binance M5 · Vol"
        );
        assert_eq!(
            DataSource::Binance.badge_colors(),
            DataSource::Fortress.badge_colors()
        );
        assert_eq!(source_badge_label(DataSource::Yahoo, true), "Yahoo");
        assert_eq!(source_badge_label(DataSource::Yahoo, false), "Yahoo");
        assert_eq!(
            source_badge_label(DataSource::OfflineFixture, false),
            "Offline fixture"
        );
    }

    #[::core::prelude::v1::test]
    fn drawings_persist_across_timeframes_and_isolate_tickers() {
        let mut chart = ChartState::new(&august_london_study());
        let xau = chart.active_symbol().to_string();
        assert_eq!(xau, "XAUUSD");
        let bars: Vec<Bar> = (0..100)
            .map(|i| sample_bar(i * 300, 2500.0 + i as f64, 2502.0 + i as f64, 2499.0 + i as f64, 2501.0 + i as f64, 100.0))
            .collect();
        chart.raw_m5 = Some(bars.clone());
        chart.bars = bars;

        let p1 = crate::drawings::DrawingPoint {
            timestamp: 900,
            price: 2505.0,
        };
        let p2 = crate::drawings::DrawingPoint {
            timestamp: 3_600,
            price: 2520.0,
        };
        let d = chart.drawings.active_mut(&xau);
        d.start_or_commit_click(DrawingTool::HLine, p1);
        d.start_or_commit_click(DrawingTool::VLine, p1);
        d.start_or_commit_click(DrawingTool::Trendline, p1);
        d.start_or_commit_click(DrawingTool::Trendline, p2);
        d.start_or_commit_click(DrawingTool::Box, p1);
        d.start_or_commit_click(DrawingTool::Box, p2);
        d.selected = Some(0);
        d.pending = Some(p1);

        let expected = chart.drawings.active(&xau).items.clone();
        assert_eq!(expected.len(), 4);

        for tf in [Timeframe::M15, Timeframe::H1, Timeframe::H4, Timeframe::D1, Timeframe::M5] {
            let _ = chart.switch_timeframe(tf);
            let active = chart.drawings.active(&xau);
            assert_eq!(active.items, expected, "drawings lost on {tf:?}");
            assert!(active.pending.is_none());
            assert!(active.selected.is_none());
        }

        // Switching to a different ticker must not leak XAUUSD drawings.
        assert!(chart.drawings.active("US500").items.is_empty());
    }

    #[::core::prelude::v1::test]
    fn indicators_and_toggles_persist_and_recompute_on_timeframe_switch() {
        let mut chart = ChartState::new(&august_london_study());
        let bars: Vec<Bar> = (0..120)
            .map(|i| {
                let base = 100.0 + (i as f64) * 0.5;
                sample_bar(
                    i * 300,
                    base,
                    base + 2.0,
                    base - 1.0,
                    base + 1.0,
                    100.0 + (i % 7) as f64 * 10.0,
                )
            })
            .collect();
        chart.raw_m5 = Some(bars.clone());
        chart.bars = bars;
        chart.show_session_vwap = true;
        chart.show_vwap_envelope = true;
        chart.vwap_anchor = VwapAnchor::NyOpen;
        chart.show_volume_profile = true;
        chart.show_macdv = true;
        chart.show_volume = true;
        chart.show_session_demarcators = true;
        chart.show_daily_demarkers = true;
        chart.show_weekly_demarkers = true;
        chart.indicators.add_ma();
        let indicator_count = chart.indicators.items.len();

        let rev_m5 = chart.data_revision;
        let vwap_m5 = cached_session_vwap(&chart);
        let macdv_m5 = cached_macdv(&chart);
        let ind_m5 = cached_indicator_data(&chart);
        let vp_m5 = cached_volume_profile(&chart, &(0..chart.bars.len())).unwrap();
        assert_eq!(vwap_m5.vwap.len(), 120);
        assert_eq!(macdv_m5.macdv.len(), 120);

        // M5 -> M15
        assert!(chart.switch_timeframe(Timeframe::M15));
        assert!(chart.data_revision > rev_m5);
        assert_eq!(chart.bars.len(), 40);
        assert!(chart.show_session_vwap);
        assert!(chart.show_vwap_envelope);
        assert_eq!(chart.vwap_anchor, VwapAnchor::NyOpen);
        assert!(chart.show_volume_profile);
        assert!(chart.show_macdv);
        assert!(chart.show_volume);
        assert!(chart.show_session_demarcators);
        assert!(chart.show_daily_demarkers);
        assert!(chart.show_weekly_demarkers);
        assert_eq!(chart.indicators.items.len(), indicator_count);

        let vwap_m15 = cached_session_vwap(&chart);
        let macdv_m15 = cached_macdv(&chart);
        let ind_m15 = cached_indicator_data(&chart);
        let vp_m15 = cached_volume_profile(&chart, &(0..chart.bars.len())).unwrap();
        assert_eq!(vwap_m15.vwap.len(), 40);
        assert_eq!(macdv_m15.macdv.len(), 40);
        assert_eq!(ind_m15.series[0].1.len(), 40);
        assert!(!Rc::ptr_eq(&vwap_m5, &vwap_m15));
        assert!(!Rc::ptr_eq(&macdv_m5, &macdv_m15));
        assert!(!Rc::ptr_eq(&ind_m5, &ind_m15));
        assert!(!Rc::ptr_eq(&vp_m5, &vp_m15));

        // H1 -> D1 -> H1 preserves toggles even across intraday-only gates
        assert!(chart.switch_timeframe(Timeframe::H1));
        assert!(chart.switch_timeframe(Timeframe::D1));
        assert!(chart.show_session_demarcators);
        assert!(chart.show_daily_demarkers);
        assert!(chart.show_weekly_demarkers);
        assert!(chart.show_session_vwap);
        assert!(chart.show_vwap_envelope);
        assert!(chart.show_volume_profile);
        assert!(chart.show_macdv);
        // Intraday-safe rendering doesn't panic on D1 bars
        let _ = cached_session_vwap(&chart);
        let _ = cached_macdv(&chart);
        let _ = cached_indicator_data(&chart);
        let _ = cached_volume_profile(&chart, &(0..chart.bars.len()));

        assert!(chart.switch_timeframe(Timeframe::H1));
        assert!(chart.show_session_demarcators);
        assert!(chart.show_session_vwap);
        assert!(chart.show_macdv);
    }

    fn sample_bar(ts: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Bar {
        Bar {
            timestamp: ts,
            open,
            high,
            low,
            close,
            volume,
        }
    }

    #[::core::prelude::v1::test]
    fn viewport_visible_range_and_pan_zoom() {
        let mut vp = ChartViewport {
            visible_count: 20,
            offset_from_end: 0,
        };
        assert_eq!(vp.visible_range(100), 80..100);
        assert_eq!(vp.visible_range(10), 0..10);
        assert_eq!(vp.visible_range(0), 0..0);

        vp.pan_left(30, 100);
        assert_eq!(vp.visible_range(100), 50..70);

        vp.pan_left(999, 100);
        assert_eq!(vp.visible_range(100), 0..20);

        vp.pan_right(10, 100);
        assert_eq!(vp.visible_range(100), 10..30);

        vp.zoom_in(100);
        assert!(vp.visible_count < 20);
        vp.reset();
        assert_eq!(vp.visible_count, DEFAULT_VISIBLE_BARS);
        assert_eq!(vp.offset_from_end, 0);
    }

    #[::core::prelude::v1::test]
    fn default_viewport_is_about_one_5m_ny_day() {
        assert_eq!(ChartViewport::default().visible_count, 290);
        let mut viewport = ChartViewport::default();
        viewport.clamp(50);
        assert_eq!(viewport.visible_count, 290);
        assert_eq!(viewport.visible_range(50), 0..50);
        viewport.reset();
        assert_eq!(viewport.visible_count, 290);
    }

    #[::core::prelude::v1::test]
    fn price_scale_handles_normal_and_flat_bars() {
        let bars = vec![
            sample_bar(1, 100.0, 110.0, 95.0, 105.0, 10.0),
            sample_bar(2, 105.0, 120.0, 100.0, 115.0, 15.0),
        ];
        let scale = PriceScale::from_bars(&bars, 10.0, 200.0);
        assert!(scale.min < 95.0);
        assert!(scale.max > 120.0);
        let y_high = scale.price_to_y(120.0);
        let y_low = scale.price_to_y(95.0);
        assert!(y_high < y_low, "higher price must map to smaller y");
        let round_trip = scale.y_to_price(y_high);
        assert!((round_trip - 120.0).abs() < 1e-3);

        // Flat bar edge case: max == min must not NaN or collapse to zero span.
        let flat = vec![sample_bar(1, 2500.0, 2500.0, 2500.0, 2500.0, 0.0)];
        let flat_scale = PriceScale::from_bars(&flat, 0.0, 100.0);
        assert!(flat_scale.max > flat_scale.min);
        let y_mid = flat_scale.price_to_y(2500.0);
        assert!(y_mid.is_finite());
        assert!((y_mid - 50.0).abs() < 1e-3);

        // Empty slice edge case.
        let empty = PriceScale::from_bars(&[], 0.0, 100.0);
        assert!(empty.price_to_y(0.5).is_finite());
    }

    #[::core::prelude::v1::test]
    fn index_from_x_and_fixture_generation() {
        assert_eq!(index_from_x(10.0, 0.0, 100.0, 10), Some(1));
        assert_eq!(index_from_x(99.9, 0.0, 100.0, 10), Some(9));
        assert_eq!(index_from_x(-5.0, 0.0, 100.0, 10), None);
        assert_eq!(index_from_x(105.0, 0.0, 100.0, 10), None);
        assert_eq!(index_from_x(50.0, 0.0, 100.0, 0), None);

        let study = august_london_study();
        let fixture = fixture_bars_from_study(&study, Timeframe::M5);
        assert!(!fixture.is_empty());
        assert!(fixture.iter().all(|b| b.volume == 0.0));
        assert!(fixture.iter().all(|b| b.high >= b.low));
    }

    #[::core::prelude::v1::test]
    fn demarker_timeframe_rules_cover_all_timeframes() {
        assert!(sessions_allowed_for_tf(Timeframe::M5));
        assert!(sessions_allowed_for_tf(Timeframe::M15));
        assert!(sessions_allowed_for_tf(Timeframe::H1));
        assert!(!sessions_allowed_for_tf(Timeframe::H4));
        assert!(!sessions_allowed_for_tf(Timeframe::D1));
        assert!(!weekly_demarkers_allowed_for_tf(Timeframe::M5));
        assert!(!weekly_demarkers_allowed_for_tf(Timeframe::M15));
        assert!(weekly_demarkers_allowed_for_tf(Timeframe::H1));
        assert!(weekly_demarkers_allowed_for_tf(Timeframe::H4));
        assert!(!weekly_demarkers_allowed_for_tf(Timeframe::D1));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::M5));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::M15));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::H1));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::H4));
        assert!(!daily_demarkers_allowed_for_tf(Timeframe::D1));
    }

    #[::core::prelude::v1::test]
    fn studies_timeframe_rules_cover_all_timeframes() {
        assert!(studies_allowed_for_tf(Timeframe::M5));
        assert!(studies_allowed_for_tf(Timeframe::M15));
        assert!(studies_allowed_for_tf(Timeframe::H1));
        assert!(!studies_allowed_for_tf(Timeframe::H4));
        assert!(!studies_allowed_for_tf(Timeframe::D1));
    }

    #[::core::prelude::v1::test]
    fn daily_demarkers_allowed_for_tf_covers_all_timeframes() {
        assert!(daily_demarkers_allowed_for_tf(Timeframe::M5));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::M15));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::H1));
        assert!(daily_demarkers_allowed_for_tf(Timeframe::H4));
        assert!(!daily_demarkers_allowed_for_tf(Timeframe::D1));
    }

    #[::core::prelude::v1::test]
    fn weekly_demarker_indices_find_week_changes() {
        assert!(weekly_demarker_indices(&[]).is_empty());
        assert!(weekly_demarker_indices(&[sample_bar(0, 1., 1., 1., 1., 0.)]).is_empty());
        let monday = 4 * 86_400;
        assert!(weekly_demarker_indices(&[
            sample_bar(monday, 1., 1., 1., 1., 0.),
            sample_bar(monday + 86_400, 1., 1., 1., 1., 0.),
        ])
        .is_empty());
        let friday = 8 * 86_400 + 20 * 3600;
        let next_monday = 11 * 86_400;
        assert_eq!(
            weekly_demarker_indices(&[
                sample_bar(friday, 1., 1., 1., 1., 0.),
                sample_bar(next_monday, 1., 1., 1., 1., 0.),
            ]),
            vec![1]
        );
    }

    #[::core::prelude::v1::test]
    fn daily_demarker_indices_find_new_york_close_changes() {
        assert!(daily_demarker_indices(&[]).is_empty());
        assert!(daily_demarker_indices(&[sample_bar(0, 1., 1., 1., 1., 0.)]).is_empty());

        // Both timestamps are before the July 1 21:00 UTC close (17:00 EDT).
        assert!(daily_demarker_indices(&[
            sample_bar(1_719_864_000, 1., 1., 1., 1., 0.),
            sample_bar(1_719_867_000, 1., 1., 1., 1., 0.),
        ])
        .is_empty());

        // July 1 close is 21:00 UTC while New York is on EDT.
        assert_eq!(
            daily_demarker_indices(&[
                sample_bar(1_719_867_540, 1., 1., 1., 1., 0.), // 20:59 UTC
                sample_bar(1_719_867_600, 1., 1., 1., 1., 0.), // 21:00 UTC
            ]),
            vec![1]
        );

        // January 15 close is 22:00 UTC while New York is on EST.
        assert_eq!(
            daily_demarker_indices(&[
                sample_bar(1_705_355_940, 1., 1., 1., 1., 0.), // 21:59 UTC
                sample_bar(1_705_356_000, 1., 1., 1., 1., 0.), // 22:00 UTC
            ]),
            vec![1]
        );
    }
    #[::core::prelude::v1::test]
    fn chart_breakouts_use_selected_pair_for_open_and_prior_close() {
        use bajang_core::indicators::OhlcvBar;
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        let date = 20_000_i64;
        let (open, close) = session_pair_bounds_utc(SessionPair::DeRth, date);
        let (prev_open, prev_close) = session_pair_bounds_utc(SessionPair::DeRth, date - 1);
        let bar = |timestamp, value| OhlcvBar {
            timestamp,
            open: value,
            high: value,
            low: value,
            close: value,
            volume: 1.0,
        };
        let bars = vec![
            bar(prev_open, 80.0),
            bar(prev_close - 300, 91.0),
            bar(prev_close, 900.0),
            bar(open, 120.0),
            bar(close - 300, 130.0),
            bar(close, 999.0),
        ];
        let today = compute_chart_breakouts(
            &bars,
            ReferenceAnchor::TodayOpen,
            StretchSpec::None,
            SessionPair::DeRth,
            BreakoutFilter::None,
        );
        assert_eq!(today.last().unwrap().base, 120.0);
        assert_eq!(
            (today.last().unwrap().start_ts, today.last().unwrap().end_ts),
            (open, close)
        );
        let prior = compute_chart_breakouts(
            &bars,
            ReferenceAnchor::PriorClose,
            StretchSpec::None,
            SessionPair::DeRth,
            BreakoutFilter::None,
        );
        assert_eq!(prior.last().unwrap().base, 91.0);
        assert_eq!(
            (prior.last().unwrap().start_ts, prior.last().unwrap().end_ts),
            (open, close)
        );
    }

    #[::core::prelude::v1::test]
    fn chart_drill_down_lifecycle_and_restore() {
        let study = bajang_core::studies::august_london_study();
        let mut chart = ChartState::new(&study);
        // Provide 600 M5 bars (50 hours) so resampling to H4/H1/M15/M5 works locally.
        let base_ts = 1_700_000_000;
        let raw_m5: Vec<Bar> = (0..600)
            .map(|i| {
                let p = 3550.0 + (i as f64) * 0.1;
                sample_bar(base_ts + i as i64 * 300, p, p + 2.0, p - 1.5, p + 0.5, 20.0)
            })
            .collect();
        chart.raw_m5 = Some(raw_m5);
        assert!(chart.switch_timeframe(Timeframe::H4));
        chart.viewport.visible_count = 15;
        chart.viewport.offset_from_end = 2;
        chart.viewport.clamp(chart.bars.len());
        let saved_vis = chart.viewport.visible_count;
        let saved_off = chart.viewport.offset_from_end;

        let target_bar = chart.bars[3];
        let sym = chart.active_symbol().to_string();
        chart.drawings.active_mut(&sym).tool = DrawingTool::Drill;

        assert!(chart.start_drill(3, Timeframe::M5));
        assert_eq!(chart.timeframe, Timeframe::M5);
        assert_eq!(chart.drawings.active(&sym).tool, DrawingTool::None);
        let ctx = chart.drill_context.as_ref().expect("drill context active");
        assert_eq!(ctx.source_tf, Timeframe::H4);
        assert_eq!(ctx.source_open_ts, target_bar.timestamp);
        assert_eq!(ctx.high, target_bar.high);
        assert_eq!(ctx.low, target_bar.low);
        assert_eq!(ctx.prev_visible_count, saved_vis);
        assert_eq!(ctx.prev_offset_from_end, saved_off);

        // Switching to another lower TF keeps drill_context and show_demarkers intact.
        assert!(chart.drill_context.as_ref().unwrap().show_demarkers);
        assert!(chart.toggle_drill_demarkers());
        assert!(!chart.drill_context.as_ref().unwrap().show_demarkers);
        assert!(chart.switch_timeframe(Timeframe::M15));
        assert!(chart.drill_context.is_some());
        assert!(!chart.drill_context.as_ref().unwrap().show_demarkers);
        assert!(chart.switch_timeframe(Timeframe::H1));
        assert!(chart.drill_context.is_some());
        assert!(!chart.drill_context.as_ref().unwrap().show_demarkers);
        assert!(chart.toggle_drill_demarkers());
        assert!(chart.drill_context.as_ref().unwrap().show_demarkers);

        // Pin H/L writes UTC-anchored lines into DrawingStore and prevents duplicates.
        assert!(chart.pin_drill_hl());
        assert_eq!(
            chart.drawings.active(&sym).items,
            vec![
                Drawing::HLine {
                    price: target_bar.high,
                    start_ts: Some(target_bar.timestamp),
                },
                Drawing::HLine {
                    price: target_bar.low,
                    start_ts: Some(target_bar.timestamp),
                },
            ]
        );
        assert!(!chart.pin_drill_hl());
        assert_eq!(chart.drawings.active(&sym).items.len(), 2);

        // Back restores source_tf, saved viewport, and clears drill_context.
        assert_eq!(chart.back_from_drill(), Some(true));
        assert!(chart.drill_context.is_none());
        assert_eq!(chart.timeframe, Timeframe::H4);
        assert_eq!(chart.viewport.visible_count, saved_vis);
        assert_eq!(chart.viewport.offset_from_end, saved_off);

        // Drilling from M5 is strictly a no-op.
        assert!(chart.switch_timeframe(Timeframe::M5));
        assert!(!chart.start_drill(0, Timeframe::M5));
        assert!(chart.drill_context.is_none());

        // Switching to >= source_tf clears drill_context.
        assert!(chart.switch_timeframe(Timeframe::H4));
        assert!(chart.start_drill(2, Timeframe::M5));
        assert!(chart.drill_context.is_some());
        assert!(chart.switch_timeframe(Timeframe::H4));
        assert!(chart.drill_context.is_none());

        // Symbol change clears drill_context explicitly.
        assert!(chart.start_drill(2, Timeframe::M5));
        assert!(chart.drill_context.is_some());
        chart.clear_drill_context();
        assert!(chart.drill_context.is_none());
    }

    #[::core::prelude::v1::test]
    fn clean_chart_clears_indicators_overlays_and_drill_without_deleting_drawings() {
        let study = bajang_core::studies::august_london_study();
        let mut chart = ChartState::new(&study);
        let sym = chart.active_symbol().to_string();
        let base_ts = 1_700_000_000;
        let raw_m5: Vec<Bar> = (0..600)
            .map(|i| {
                let p = 3550.0 + (i as f64) * 0.1;
                sample_bar(base_ts + i as i64 * 300, p, p + 2.0, p - 1.5, p + 0.5, 20.0)
            })
            .collect();
        chart.raw_m5 = Some(raw_m5);
        assert!(chart.switch_timeframe(Timeframe::H4));
        chart.show_volume = true;
        chart.show_session_demarcators = true;
        chart.show_daily_demarkers = true;
        chart.show_weekly_demarkers = true;
        chart.demarkers_open = true;
        chart.show_session_vwap = true;
        chart.show_vwap_envelope = true;
        chart.show_volume_profile = true;
        chart.show_macdv = true;
        chart.indicators.add_ma();
        chart.indicators_open = true;
        chart.overlay_toggles.session_box = true;
        chart.overlay_toggles.ib_levels = true;
        chart.overlay_toggles.break_markers = true;

        // Add a saved drawing that must survive clean_chart().
        let p = crate::drawings::DrawingPoint {
            timestamp: chart.bars[0].timestamp,
            price: chart.bars[0].close,
        };
        chart
            .drawings
            .active_mut(&sym)
            .start_or_commit_click(DrawingTool::HLine, p);
        chart.drawings.active_mut(&sym).selected = Some(0);
        assert_eq!(chart.drawings.active(&sym).items.len(), 1);

        // Activate drill mode and context.
        chart.drawings.active_mut(&sym).tool = DrawingTool::Drill;
        assert!(chart.start_drill(2, Timeframe::M5));
        assert!(chart.drill_context.is_some());

        // Select a non-Drill drawing tool with pending state; Clean must reset it to Pointer.
        chart.drawings.active_mut(&sym).tool = DrawingTool::Box;
        chart.drawings.active_mut(&sym).pending = Some(p);
        chart.drawings.active_mut(&sym).measured = Some((p, p));

        // Enter clean mode.
        assert!(chart.clean_chart());
        assert!(!chart.show_volume);
        assert!(!chart.show_session_demarcators);
        assert!(!chart.show_daily_demarkers);
        assert!(!chart.show_weekly_demarkers);
        assert!(!chart.demarkers_open);
        assert!(!chart.show_session_vwap);
        assert!(!chart.show_vwap_envelope);
        assert!(!chart.show_volume_profile);
        assert!(!chart.show_macdv);
        assert!(chart.indicators.items.is_empty());
        assert!(!chart.indicators_open);
        assert_eq!(chart.overlay_toggles, OverlayToggles::default());
        assert!(chart.drill_context.is_none());
        assert_eq!(chart.drawings.active(&sym).tool, DrawingTool::None);
        assert!(chart.drawings.active(&sym).selected.is_none());
        assert!(chart.drawings.active(&sym).pending.is_none());
        assert!(chart.drawings.active(&sym).measured.is_none());
        assert!(!chart.show_drawings);
        // Saved drawings are preserved non-destructively.
        assert_eq!(chart.drawings.active(&sym).items.len(), 1);
    }

    #[::core::prelude::v1::test]
    fn clean_chart_when_hidden_restores_show_drawings() {
        let study = bajang_core::studies::august_london_study();
        let mut chart = ChartState::new(&study);
        assert!(chart.show_drawings);

        assert!(chart.clean_chart());
        assert!(!chart.show_drawings);

        // Clicking Clean again restores drawing visibility while keeping indicators off.
        assert!(!chart.clean_chart());
        assert!(chart.show_drawings);
        assert!(!chart.show_volume);
        assert!(!chart.show_session_vwap);
        assert!(!chart.show_macdv);
    }

    #[::core::prelude::v1::test]
    fn selecting_drawing_tool_re_enables_show_drawings() {
        let study = bajang_core::studies::august_london_study();
        let mut chart = ChartState::new(&study);
        let sym = chart.active_symbol().to_string();

        assert!(chart.clean_chart());
        assert!(!chart.show_drawings);

        // Pointer and Drill keep drawings hidden.
        chart.select_drawing_tool(DrawingTool::None);
        assert!(!chart.show_drawings);
        chart.select_drawing_tool(DrawingTool::Drill);
        assert!(!chart.show_drawings);

        // Selecting a drawing tool makes drawings visible again immediately.
        chart.select_drawing_tool(DrawingTool::Box);
        assert!(chart.show_drawings);
        assert_eq!(chart.drawings.active(&sym).tool, DrawingTool::Box);
    }

    #[::core::prelude::v1::test]
    fn ruler_ephemeral_drag_lifecycle_and_clean_mode() {
        let study = bajang_core::studies::august_london_study();
        let mut chart = ChartState::new(&study);
        let sym = chart.active_symbol().to_string();
        let p1 = crate::drawings::DrawingPoint {
            timestamp: 1000,
            price: 2000.0,
        };
        let p2 = crate::drawings::DrawingPoint {
            timestamp: 2800,
            price: 2012.5,
        };

        // Enter Clean mode: selecting Ruler keeps show_drawings == false
        // and does NOT mutate DrawingStore.
        assert!(chart.clean_chart());
        assert!(!chart.show_drawings);
        assert!(chart.drawings.by_key.is_empty());
        chart.select_drawing_tool(DrawingTool::Measure);
        assert!(!chart.show_drawings);
        assert!(chart.ruler_mode);
        assert!(chart.drawings.by_key.is_empty());

        // Ephemeral drag (Middle-Drag / Alt+Drag): start -> update -> release clears it.
        chart.start_ruler(p1, true);
        assert!(chart.ruler.is_some());
        chart.update_ruler(p2);
        assert_eq!(chart.ruler.unwrap().end, p2);
        assert!(chart.finish_ruler_drag());
        assert!(chart.ruler.is_none());

        // Never mutates DrawingStore items.
        assert!(chart.drawings.active(&sym).items.is_empty());

        // Sticky Ruler tool drag: release keeps overlay visible until Esc.
        chart.start_ruler(p1, false);
        chart.update_ruler(p2);
        assert!(chart.finish_ruler_drag());
        let sticky = chart.ruler.expect("sticky ruler stays visible after mouse up");
        assert!(!sticky.dragging);
        assert_eq!(sticky.end, p2);

        // Esc cancels ruler overlay and exits Ruler mode back to Pointer.
        assert!(chart.cancel_ruler());
        assert!(chart.ruler.is_none());
        assert!(!chart.ruler_mode);
        assert_eq!(chart.drawings.active(&sym).tool, DrawingTool::None);
        assert!(!chart.cancel_ruler());
    }

    #[::core::prelude::v1::test]
    fn ticker_dropdown_filters_fortress_and_yahoo_case_insensitively() {
        let presets = vec![
            SymbolPreset {
                ticker: "XAUUSD".into(),
                label: "Gold".into(),
            },
            SymbolPreset {
                ticker: "EURUSD".into(),
                label: "Euro / USD".into(),
            },
        ];
        let custom = vec!["BTC-USD".to_string(), "ES=F".to_string()];

        assert_eq!(filter_fortress_presets(&presets, "").len(), 2);
        let gold = filter_fortress_presets(&presets, "gold");
        assert_eq!(gold.len(), 1);
        assert_eq!(gold[0].1.ticker, "XAUUSD");

        let nv = filter_yahoo_symbols(&custom, "nvd");
        assert_eq!(nv.len(), 1);
        assert_eq!(nv[0].0, "NVDA");
        assert!(!nv[0].2);

        let btc = filter_yahoo_symbols(&custom, "btc");
        assert_eq!(btc.len(), 1);
        assert_eq!(btc[0].0, "BTC-USD");
        assert!(btc[0].2);
    }

    #[::core::prelude::v1::test]
    fn resolve_ticker_submit_routes_fortress_blocks_fx_and_dedupes_yahoo() {
        let presets = vec![
            SymbolPreset {
                ticker: "XAUUSD".into(),
                label: "Gold".into(),
            },
            SymbolPreset {
                ticker: "EURUSD".into(),
                label: "EUR/USD".into(),
            },
            SymbolPreset {
                ticker: "US500".into(),
                label: "US 500".into(),
            },
        ];
        let mut custom = Vec::new();

        // Empty query
        assert_eq!(
            resolve_ticker_submit("   ", &presets, &mut custom),
            TickerSubmitResult::Empty
        );

        // Exact Fortress match routes directly to Fortress
        assert_eq!(
            resolve_ticker_submit("  xauusd ", &presets, &mut custom),
            TickerSubmitResult::Fortress {
                index: 0,
                symbol: "XAUUSD".into(),
            }
        );
        assert_eq!(
            resolve_ticker_submit("us500", &presets, &mut custom),
            TickerSubmitResult::Fortress {
                index: 2,
                symbol: "US500".into(),
            }
        );

        // Blocked FX/Metal/CFD not in Fortress returns guard error
        match resolve_ticker_submit("GBPJPY", &presets, &mut custom) {
            TickerSubmitResult::Blocked(msg) => {
                assert!(msg.contains("Fortress/Dukascopy"));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
        assert!(custom.is_empty());

        // Starter Yahoo symbol routes to Yahoo without duplicating into custom
        assert_eq!(
            resolve_ticker_submit("aapl", &presets, &mut custom),
            TickerSubmitResult::Yahoo {
                symbol: "AAPL".into(),
                added: false,
            }
        );
        assert!(custom.is_empty());

        // Valid custom Equity/Future/Index/Crypto appends once without duplicates
        for (input, expected) in [
            ("es=f", "ES=F"),
            ("^gspc", "^GSPC"),
            ("btc-usd", "BTC-USD"),
            ("pltr", "PLTR"),
        ] {
            assert_eq!(
                resolve_ticker_submit(input, &presets, &mut custom),
                TickerSubmitResult::Yahoo {
                    symbol: expected.into(),
                    added: true,
                }
            );
            assert_eq!(
                resolve_ticker_submit(input, &presets, &mut custom),
                TickerSubmitResult::Yahoo {
                    symbol: expected.into(),
                    added: false,
                }
            );
        }
        assert_eq!(custom, vec!["ES=F", "^GSPC", "BTC-USD", "PLTR"]);

        // Add-row visibility helper
        assert_eq!(
            should_show_add_yahoo_row("xauusd", &presets, &custom),
            None
        );
        assert_eq!(should_show_add_yahoo_row("SPY", &presets, &custom), None);
        assert_eq!(
            should_show_add_yahoo_row("btc-usd", &presets, &custom),
            None
        );
        assert_eq!(
            should_show_add_yahoo_row(" amd ", &presets, &custom),
            Some("AMD".into())
        );
    }

    #[::core::prelude::v1::test]
    fn binance_dropdown_filters_symbols_and_resolves_selection_and_parquet_path() {
        // Full default watchlist is exposed when query is empty.
        let all = filter_binance_symbols("");
        assert_eq!(all, default_binance_watchlist());

        // Case-insensitive filtering by ticker and human label.
        assert_eq!(filter_binance_symbols("sol"), vec!["SOLUSDT"]);
        assert_eq!(filter_binance_symbols("bitcoin"), vec!["BTCUSDT"]);
        assert_eq!(filter_binance_symbols("LINK"), vec!["LINKUSDT"]);
        assert!(filter_binance_symbols("does-not-exist").is_empty());

        // Submitting a Binance watchlist symbol routes to Binance and suppresses Yahoo "+ Load".
        let presets = vec![SymbolPreset {
            ticker: "XAUUSD".into(),
            label: "Gold".into(),
        }];
        let mut custom = Vec::new();
        assert_eq!(
            resolve_ticker_submit("  btcusdt ", &presets, &mut custom),
            TickerSubmitResult::Binance {
                symbol: "BTCUSDT".into(),
            }
        );
        assert!(custom.is_empty());
        assert_eq!(
            should_show_add_yahoo_row("ethusdt", &presets, &custom),
            None
        );

        // Canonical Parquet path resolves under <data_root>/binance/m5/<symbol>_m5.parquet.
        let root = std::path::Path::new("/tmp/bajang-test-root");
        assert_eq!(
            resolve_binance_parquet_path(root, "BTCUSDT"),
            root.join("binance").join("m5").join("btcusdt_m5.parquet")
        );
        assert_eq!(
            resolve_binance_parquet_path(root, "sol-usd"),
            root.join("binance").join("m5").join("solusdt_m5.parquet")
        );
    }

    #[::core::prelude::v1::test]
    fn sync_banner_opacity_holds_fades_and_clears() {
        // Hold phase (0.0..=4.0s)
        assert_eq!(sync_banner_opacity(-0.5), 1.0);
        assert_eq!(sync_banner_opacity(0.0), 1.0);
        assert_eq!(sync_banner_opacity(2.5), 1.0);
        assert_eq!(sync_banner_opacity(4.0), 1.0);
        assert_eq!(sync_banner_opacity(f32::NAN), 1.0);

        // Linear fade phase (4.0..=5.0s)
        assert!((sync_banner_opacity(4.25) - 0.75).abs() < 1e-5);
        assert!((sync_banner_opacity(4.5) - 0.5).abs() < 1e-5);
        assert!((sync_banner_opacity(4.75) - 0.25).abs() < 1e-5);

        // Gone after 5.0s
        assert_eq!(sync_banner_opacity(5.0), 0.0);
        assert_eq!(sync_banner_opacity(5.5), 0.0);
        assert_eq!(sync_banner_opacity(60.0), 0.0);
    }

    #[::core::prelude::v1::test]
    fn format_fortress_sync_message_collapses_up_to_date() {
        assert_eq!(
            format_fortress_sync_message("XAUUSD", "XAUUSD: already up to date\n", ""),
            "Up to date · XAUUSD"
        );
        assert_eq!(
            format_fortress_sync_message("EURUSD", "", "0 new bars added"),
            "Up to date · EURUSD"
        );
        assert_eq!(
            format_fortress_sync_message("US500", "no new bars available", ""),
            "Up to date · US500"
        );
        assert_eq!(
            format_fortress_sync_message("XAUUSD", "appended 42 bars", ""),
            "Synced XAUUSD"
        );
    }
}
