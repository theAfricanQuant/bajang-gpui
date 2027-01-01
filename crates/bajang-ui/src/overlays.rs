//! Study-driven IB12 overlay computation and GPUI drawing helpers.
//!
//! Uses `bajang_core::studies::measure_ib12` for IB12 level and 0.5x extension
//! parity, while live break detection and outcome classification require a
//! candle **close** strictly beyond IB High (`close > ib_high`) or IB Low
//! (`close < ib_low`). Wick-only pokes never trigger a break or marker.

use bajang_core::stretch::{
    apply_stretch_to_ib, compute_reference_prices, compute_stretch_series, DailyOhlc,
    ReferenceAnchor, StretchSpec,
};
use bajang_core::studies::{measure_ib12, Outcome, SessionRow, Study, IB_BARS};
use bajang_data::{Bar, Timeframe};
use gpui::*;

use crate::theme::{c, DOWN_FG, MAROON, NEUTRAL_FG, UP_FG, WARN_FG};

pub const MIN_IB_BARS: usize = 1;
pub const MAX_IB_BARS: usize = 25;
pub const DEFAULT_IB_BARS: usize = IB_BARS;

/// Clamps an IB bar count to the supported `1..=25` range.
pub fn clamp_ib_bars(n: usize) -> usize {
    n.clamp(MIN_IB_BARS, MAX_IB_BARS)
}

// ---------------------------------------------------------------- toggles ---

/// Live visibility toggles for each IB12 overlay layer on the active study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlayToggles {
    pub session_box: bool,
    pub ib_levels: bool,
    pub break_markers: bool,
    pub levels: OverlayLevels,
    // Kept for the extra-study module's existing fixture API.
    pub half_ext: bool,
    pub quadrants: bool,
    pub ext_1x: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlayLevels {
    pub quad_25: bool,
    pub quad_50: bool,
    pub quad_75: bool,
    pub ext_05: bool,
    pub ext_10: bool,
    pub ext_15: bool,
    pub ext_20: bool,
}

impl OverlayLevels {
    pub fn all_quadrants_selected(&self) -> bool {
        self.quad_25 && self.quad_50 && self.quad_75
    }

    pub fn toggle_all_quadrants(&mut self) {
        let selected = !self.all_quadrants_selected();
        self.quad_25 = selected;
        self.quad_50 = selected;
        self.quad_75 = selected;
    }

    #[cfg(test)]
    pub fn all_extensions_selected(&self) -> bool {
        self.ext_05 && self.ext_10 && self.ext_15 && self.ext_20
    }

    #[cfg(test)]
    pub fn toggle_all_extensions(&mut self) {
        let selected = !self.all_extensions_selected();
        self.ext_05 = selected;
        self.ext_10 = selected;
        self.ext_15 = selected;
        self.ext_20 = selected;
    }

    pub fn active_count(&self) -> usize {
        [
            self.quad_25,
            self.quad_50,
            self.quad_75,
            self.ext_05,
            self.ext_10,
            self.ext_15,
            self.ext_20,
        ]
        .into_iter()
        .filter(|enabled| *enabled)
        .count()
    }

    pub fn is_empty(&self) -> bool {
        self.active_count() == 0
    }
}

// ------------------------------------------------------------ study style ---

/// Distinct visual identity for each study's overlay layer.
#[derive(Debug, Clone, Copy)]
pub struct StudyOverlayStyle {
    pub short_name: &'static str,
    pub accent: Rgba,
    pub box_fill: Rgba,
    pub box_border: Rgba,
    pub badge_bg: Rgba,
    pub ext_color: Rgba,
}

pub fn with_alpha(color: Rgba, a: f32) -> Rgba {
    Rgba {
        r: color.r,
        g: color.g,
        b: color.b,
        a,
    }
}

fn style_for_overlay(base: &StudyOverlayStyle, label: &str) -> StudyOverlayStyle {
    let accent = match label {
        "London" => c(0x38bdf8),
        "New York" => c(0xeab308),
        _ => return *base,
    };
    StudyOverlayStyle {
        short_name: base.short_name,
        accent,
        box_fill: with_alpha(accent, 0.10),
        box_border: with_alpha(accent, 0.38),
        badge_bg: with_alpha(accent, 0.18),
        ext_color: with_alpha(accent, 0.65),
    }
}

pub fn study_style(study: &Study) -> StudyOverlayStyle {
    if study.provenance_kind == "illustrative" {
        let accent = c(0xa78bfa); // Purple for June (Illustrative)
        StudyOverlayStyle {
            short_name: "June",
            accent,
            box_fill: with_alpha(accent, 0.13),
            box_border: with_alpha(accent, 0.42),
            badge_bg: with_alpha(accent, 0.18),
            ext_color: with_alpha(accent, 0.65),
        }
    } else if study.study_key == "asian-range" {
        let accent = c(0x2dd4bf);
        StudyOverlayStyle {
            short_name: "Asian Range",
            accent,
            box_fill: with_alpha(accent, 0.12),
            box_border: with_alpha(accent, 0.42),
            badge_bg: with_alpha(accent, 0.18),
            ext_color: with_alpha(accent, 0.65),
        }
    } else if study.study_key.contains("ny-open") {
        let accent = c(0xfbbf24); // Amber for New York Open
        StudyOverlayStyle {
            short_name: "New York",
            accent,
            box_fill: with_alpha(accent, 0.12),
            box_border: with_alpha(accent, 0.42),
            badge_bg: with_alpha(accent, 0.18),
            ext_color: with_alpha(accent, 0.65),
        }
    } else {
        let accent = c(0x60a5fa); // Blue for London Open
        StudyOverlayStyle {
            short_name: "London",
            accent,
            box_fill: with_alpha(accent, 0.12),
            box_border: with_alpha(accent, 0.42),
            badge_bg: with_alpha(accent, 0.18),
            ext_color: with_alpha(accent, 0.65),
        }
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

/// Returns the UTC day index of the `n`-th Sunday (1-indexed) in `(year, month)`.
fn nth_sunday_day(year: i64, month: u32, n: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    // 1970-01-01 (day 0) was Thursday (4); Sunday is 0.
    let weekday = (first + 4).rem_euclid(7);
    let first_sunday = first + (7 - weekday) % 7;
    first_sunday + (n - 1) * 7
}

/// Returns the UTC day index of the last Sunday in `(year, month)`.
fn last_sunday_day(year: i64, month: u32) -> i64 {
    let next_first = if month == 12 {
        days_from_civil(year + 1, 1, 1)
    } else {
        days_from_civil(year, month + 1, 1)
    };
    let last_day = next_first - 1;
    let weekday = (last_day + 4).rem_euclid(7);
    last_day - weekday
}

/// Returns true if `ts_utc` falls inside US DST (EDT, UTC-4):
/// 2nd Sunday in March 07:00 UTC through 1st Sunday in November 06:00 UTC.
fn is_us_dst(year: i64, ts_utc: i64) -> bool {
    let start = nth_sunday_day(year, 3, 2) * 86_400 + 7 * 3_600;
    let end = nth_sunday_day(year, 11, 1) * 86_400 + 6 * 3_600;
    ts_utc >= start && ts_utc < end
}

/// Returns true if `ts_utc` falls inside UK DST (BST, UTC+1):
/// last Sunday in March 01:00 UTC through last Sunday in October 01:00 UTC.
fn is_uk_dst(year: i64, ts_utc: i64) -> bool {
    let start = last_sunday_day(year, 3) * 86_400 + 3_600;
    let end = last_sunday_day(year, 10) * 86_400 + 3_600;
    ts_utc >= start && ts_utc < end
}

/// DST-aware UTC session start minute-of-day on 5m bars for empirical studies
/// on the given UTC day index.
///
/// - **New York Open (`09:30 America/New_York`):** 13:30 UTC (EDT) / 14:30 UTC (EST).
/// - **London Open (`08:00 Europe/London`):** 07:00 UTC (BST) / 08:00 UTC (GMT).
/// - Returns `None` for illustrative studies (which use fixture `SessionRow`s).
pub fn study_session_start_utc_minutes(study: &Study, utc_day: i64) -> Option<i64> {
    if study.provenance_kind == "illustrative" {
        return None;
    }
    let (year, _, _) = civil_from_days(utc_day);
    if study.study_key == "asian-range" {
        let (open, _) = bajang_core::sessions::session_pair_bounds_utc(
            bajang_core::sessions::SessionPair::AsianSession,
            utc_day,
        );
        return Some(open.rem_euclid(86_400) / 60);
    }
    if study.study_key.contains("ny-open") {
        let ts_edt_open = utc_day * 86_400 + (13 * 60 + 30) * 60;
        if is_us_dst(year, ts_edt_open) {
            Some(13 * 60 + 30) // 13:30 UTC (EDT / UTC-4)
        } else {
            Some(14 * 60 + 30) // 14:30 UTC (EST / UTC-5)
        }
    } else {
        let ts_bst_open = utc_day * 86_400 + (7 * 60) * 60;
        if is_uk_dst(year, ts_bst_open) {
            Some(7 * 60) // 07:00 UTC (BST / UTC+1)
        } else {
            Some(8 * 60) // 08:00 UTC (GMT / UTC+0)
        }
    }
}

fn study_session_local_label(study: &Study) -> &'static str {
    if study.study_key == "asian-range" {
        "Asian Range"
    } else if study.study_key.contains("ny-open") {
        "09:30 ET"
    } else {
        "08:00 UK"
    }
}

// ------------------------------------------------------------ overlay data ---

/// One computed IB12 overlay segment aligned to indices inside `bars`.
#[derive(Debug, Clone, PartialEq)]
pub struct IbOverlay {
    pub date: String,
    pub study_label: &'static str,
    pub is_fixture: bool,
    pub ib_start_idx: usize,
    /// Exclusive bar index of the end of the IB window.
    pub ib_end_idx: usize,
    /// Exclusive bar index of the end of the session (where horizontal lines stop).
    pub session_end_idx: usize,
    /// UTC timestamp at which this session's horizontal levels stop.
    pub session_end_ts: i64,
    pub ib_high: f64,
    pub ib_low: f64,
    pub half_ext_up: f64,
    pub half_ext_down: f64,
    pub outcome: Outcome,
    pub reached_half_ib_ext: bool,
    pub first_break_up_idx: Option<usize>,
    pub first_break_down_idx: Option<usize>,
}

/// Trigger thresholds for an IB overlay, preserving the plain levels when the
/// selected stretch is zero.
pub fn stretch_trigger_levels(ib_high: f64, ib_low: f64, stretch: f64) -> (f64, f64) {
    apply_stretch_to_ib(ib_high, ib_low, stretch)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BreakoutDay {
    pub day_key: i64,
    pub base: Option<f64>,
    pub offset: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BreakoutSegment {
    pub day_key: i64,
    pub base: f64,
    pub offset: f64,
    pub start_ts: i64,
    pub end_ts: i64,
    pub session: Option<bajang_core::sessions::MarketSession>,
}

pub fn compute_breakout_days(
    days: &[DailyOhlc],
    anchor: ReferenceAnchor,
    spec: StretchSpec,
) -> Vec<BreakoutDay> {
    let bases = compute_reference_prices(days, anchor);
    let offsets = compute_stretch_series(days, spec);
    days.iter()
        .enumerate()
        .map(|(i, day)| BreakoutDay {
            day_key: day.day_key,
            base: bases[i],
            offset: offsets[i],
        })
        .collect()
}

/// Builds pair-bounded chart intervals using each completed pair's OHLC and the selected prior-day anchor.
pub fn compute_breakout_segments(
    bars: &[bajang_core::indicators::OhlcvBar],
    days: &[DailyOhlc],
    anchor: ReferenceAnchor,
    spec: StretchSpec,
    pair: bajang_core::sessions::SessionPair,
) -> Vec<BreakoutSegment> {
    use bajang_core::sessions::session_pair_bounds_utc;

    #[derive(Clone, Copy)]
    struct PairOhlc {
        open: f64,
        high: f64,
        low: f64,
        close: f64,
    }

    let daily = compute_breakout_days(days, anchor, spec);
    let mut dates: Vec<i64> = bars
        .iter()
        .map(|bar| bar.timestamp.div_euclid(86_400))
        .collect();
    dates.sort_unstable();
    dates.dedup();

    let mut result = Vec::new();
    let mut bar_idx = 0;
    let mut daily_idx = 0;
    let mut previous_pair: Option<PairOhlc> = None;
    // Both dates and bars are chronological. Keep one monotonically advancing
    // cursor so each source bar is visited at most once across all dates.
    for date in dates {
        let (start_ts, end_ts) = session_pair_bounds_utc(pair, date);
        while bar_idx < bars.len() && bars[bar_idx].timestamp < start_ts {
            bar_idx += 1;
        }

        let mut current_pair: Option<PairOhlc> = None;
        while bar_idx < bars.len() && bars[bar_idx].timestamp < end_ts {
            let bar = &bars[bar_idx];
            bar_idx += 1;
            if bar.timestamp < start_ts
                || !(bar.open.is_finite()
                    && bar.high.is_finite()
                    && bar.low.is_finite()
                    && bar.close.is_finite())
            {
                continue;
            }
            match &mut current_pair {
                Some(pair_ohlc) => {
                    pair_ohlc.high = pair_ohlc.high.max(bar.high);
                    pair_ohlc.low = pair_ohlc.low.min(bar.low);
                    pair_ohlc.close = bar.close;
                }
                None => {
                    current_pair = Some(PairOhlc {
                        open: bar.open,
                        high: bar.high,
                        low: bar.low,
                        close: bar.close,
                    });
                }
            }
        }
        let Some(current_pair) = current_pair else {
            continue;
        };

        if days.first().is_none_or(|day| day.day_key > date) {
            previous_pair = Some(current_pair);
            continue;
        }
        while daily_idx + 1 < days.len() && days[daily_idx + 1].day_key <= date {
            daily_idx += 1;
        }
        let Some(offset) = daily.get(daily_idx).and_then(|day| day.offset) else {
            previous_pair = Some(current_pair);
            continue;
        };
        let base = match anchor {
            ReferenceAnchor::TodayOpen => current_pair.open,
            prior_anchor => {
                let Some(previous) = previous_pair else {
                    previous_pair = Some(current_pair);
                    continue;
                };
                match prior_anchor {
                    ReferenceAnchor::PriorClose => previous.close,
                    ReferenceAnchor::PriorHigh => previous.high,
                    ReferenceAnchor::PriorLow => previous.low,
                    ReferenceAnchor::PriorHl2 => (previous.high + previous.low) / 2.0,
                    ReferenceAnchor::PriorHlc3 => {
                        (previous.high + previous.low + previous.close) / 3.0
                    }
                    ReferenceAnchor::PriorOhlc4 => {
                        (previous.open + previous.high + previous.low + previous.close) / 4.0
                    }
                    ReferenceAnchor::PriorHlcc4 => {
                        (previous.high + previous.low + 2.0 * previous.close) / 4.0
                    }
                    ReferenceAnchor::TodayOpen => unreachable!(),
                }
            }
        };
        if base.is_finite() {
            result.push(BreakoutSegment {
                day_key: date,
                base,
                offset,
                start_ts,
                end_ts,
                session: Some(match pair {
                    bajang_core::sessions::SessionPair::AsianSession
                    | bajang_core::sessions::SessionPair::JpRth => {
                        bajang_core::sessions::MarketSession::Asian
                    }
                    bajang_core::sessions::SessionPair::UkRth
                    | bajang_core::sessions::SessionPair::LondonSession => {
                        bajang_core::sessions::MarketSession::London
                    }
                    _ => bajang_core::sessions::MarketSession::NewYork,
                }),
            });
        }
        previous_pair = Some(current_pair);
    }
    result
}

/// Full result of computing overlays for the active study against loaded bars.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayComputation {
    pub overlays: Vec<IbOverlay>,
    pub status_chip: Option<String>,
    pub is_illustrative: bool,
}

impl OverlayComputation {
    /// Latest computed overlay segment (used for chart header badge & axis tags).
    pub fn latest(&self) -> Option<&IbOverlay> {
        self.overlays.last()
    }
}

fn effective_price_digits(study_digits: u32, sample_price: f64) -> u32 {
    if sample_price.is_finite() && sample_price.abs() < 2.0 {
        study_digits.max(5)
    } else {
        study_digits
    }
}

fn to_price_units(price: f64, scale: f64) -> i64 {
    (price * scale).round() as i64
}

/// Exact integer-derived 0.5x IB extension levels matching `measure_ib12`.
fn half_extensions_from_units(ib_high_u: i64, ib_low_u: i64, scale: f64) -> (f64, f64) {
    let half_width = (ib_high_u - ib_low_u) as i128 as f64 * 0.5;
    let ext_up = (ib_high_u as f64 + half_width) / scale;
    let ext_down = (ib_low_u as f64 - half_width) / scale;
    (ext_up, ext_down)
}

/// Detects IB breaks confirmed strictly by candle **close**:
/// - upside break: `bar.close > ib_high`
/// - downside break: `bar.close < ib_low`
///
/// Wick-only pokes (`high > ib_high` with `close <= ib_high`, or
/// `low < ib_low` with `close >= ib_low`) never count as a break or place a
/// break marker.
fn detect_close_breaks(
    session_bars: &[Bar],
    ib_bars: usize,
    ib_high_u: i64,
    ib_low_u: i64,
    ib_start_idx: usize,
    scale: f64,
) -> (Outcome, Option<usize>, Option<usize>) {
    let mut first_break_up_idx = None;
    let mut first_break_down_idx = None;
    if session_bars.len() > ib_bars {
        for (offset, bar) in session_bars[ib_bars..].iter().enumerate() {
            let close_u = to_price_units(bar.close, scale);
            let abs_idx = ib_start_idx + ib_bars + offset;
            if first_break_up_idx.is_none() && close_u > ib_high_u {
                first_break_up_idx = Some(abs_idx);
            }
            if first_break_down_idx.is_none() && close_u < ib_low_u {
                first_break_down_idx = Some(abs_idx);
            }
            if first_break_up_idx.is_some() && first_break_down_idx.is_some() {
                break;
            }
        }
    }
    let outcome = match (first_break_up_idx.is_some(), first_break_down_idx.is_some()) {
        (false, false) => Outcome::NoBreak,
        (true, false) => Outcome::SingleUp,
        (false, true) => Outcome::SingleDown,
        (true, true) => Outcome::DoubleBreak,
    };
    (outcome, first_break_up_idx, first_break_down_idx)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

fn iso_date_from_day(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn fixture_session_overlay(
    row: &SessionRow,
    study_label: &'static str,
    price_digits: u32,
    ib_start_idx: usize,
    session_end_idx: usize,
) -> Option<IbOverlay> {
    if row.outcome == Outcome::Excluded {
        return None;
    }
    let (ib_high, ib_low) = (row.ib_high?, row.ib_low?);
    let digits = effective_price_digits(price_digits, ib_high);
    let scale = 10f64.powi(digits as i32);
    let ib_high_u = to_price_units(ib_high, scale);
    let ib_low_u = to_price_units(ib_low, scale);
    let (half_ext_up, half_ext_down) = half_extensions_from_units(ib_high_u, ib_low_u, scale);

    let post_idx = if session_end_idx > ib_start_idx + 1 {
        Some(ib_start_idx + 1)
    } else {
        None
    };
    let (first_break_up_idx, first_break_down_idx) = match row.outcome {
        Outcome::SingleUp => (post_idx, None),
        Outcome::SingleDown => (None, post_idx),
        Outcome::DoubleBreak => (post_idx, post_idx),
        Outcome::NoBreak | Outcome::Excluded => (None, None),
    };

    Some(IbOverlay {
        date: row.date.clone(),
        study_label,
        is_fixture: true,
        ib_start_idx,
        ib_end_idx: ib_start_idx + 1,
        session_end_idx,
        session_end_ts: 0,
        ib_high: ib_high_u as f64 / scale,
        ib_low: ib_low_u as f64 / scale,
        half_ext_up,
        half_ext_down,
        outcome: row.outcome,
        reached_half_ib_ext: row.reached_half_ib_ext.unwrap_or(false),
        first_break_up_idx,
        first_break_down_idx,
    })
}

/// Computes fixture overlays aligned to `fixture_bars_from_study` (3 bars per
/// valid session row).
fn compute_fixture_overlays(
    study: &Study,
    bars: &[Bar],
    is_illustrative: bool,
) -> OverlayComputation {
    let style = study_style(study);
    let mut overlays = Vec::new();
    let mut bar_cursor = 0usize;

    for row in &study.sessions {
        let has_fixture_bar =
            row.ib_high.is_some() && row.ib_low.is_some() && row.outcome != Outcome::Excluded;

        if has_fixture_bar && bar_cursor + 3 <= bars.len() {
            if let Some(ov) = fixture_session_overlay(
                row,
                style.short_name,
                study.price_digits,
                bar_cursor,
                bar_cursor + 3,
            ) {
                overlays.push(ov);
            }
            bar_cursor += 3;
        }
    }

    // Illustrative June rows have `post_high/post_low == None`, so build
    // synthetic overlays from the study's non-excluded `SessionRow`s cleanly.
    if overlays.is_empty() {
        let valid_rows: Vec<&SessionRow> = study
            .sessions
            .iter()
            .filter(|r| r.outcome != Outcome::Excluded && r.ib_high.is_some() && r.ib_low.is_some())
            .collect();
        if let Some(last_row) = valid_rows.last() {
            let n = bars.len();
            let (ib_start, session_end) = if n >= 3 {
                (n.saturating_sub(3), n)
            } else {
                (0, n)
            };
            if let Some(ov) = fixture_session_overlay(
                last_row,
                style.short_name,
                study.price_digits,
                ib_start,
                session_end,
            ) {
                overlays.push(ov);
            }
        }
    }

    let status_chip = if is_illustrative {
        Some("Illustrative fixture".to_string())
    } else {
        Some("Offline fixture".to_string())
    };

    OverlayComputation {
        overlays,
        status_chip,
        is_illustrative,
    }
}

/// NY Close (17:00 America/New_York) as a UTC timestamp for a UTC date.
pub fn new_york_close_utc(day: i64) -> i64 {
    let approximate = day * 86_400 + 17 * 3_600;
    let (year, _, _) = civil_from_days(day);
    let offset = if is_us_dst(year, approximate) { 4 } else { 5 };
    day * 86_400 + (17 + offset) * 3_600
}

/// Maps an absolute source bar index to the displayed candle containing its timestamp.
pub fn timestamp_bar_index(source_ts: i64, displayed: &[Bar]) -> Option<usize> {
    if displayed.is_empty() {
        return None;
    }
    match displayed.binary_search_by_key(&source_ts, |bar| bar.timestamp) {
        Ok(i) => Some(i),
        Err(0) => Some(0),
        Err(i) if i >= displayed.len() => Some(displayed.len() - 1),
        Err(i) => Some(i - 1),
    }
}

/// Reindexes 5m study markers and boundaries onto displayed candles by timestamp.
pub fn map_overlay_indices(overlays: &mut [IbOverlay], source: &[Bar], displayed: &[Bar]) {
    for ov in overlays {
        let source_ib_start_idx = ov.ib_start_idx;
        let source_ib_end_idx = ov.ib_end_idx;
        let map = |idx: usize| {
            source
                .get(idx)
                .and_then(|bar| timestamp_bar_index(bar.timestamp, displayed))
        };
        if let Some(idx) = map(source_ib_start_idx) {
            ov.ib_start_idx = idx;
        }
        // `ib_end_idx` is exclusive. Map the last included 5m candle, then
        // restore exclusive semantics in displayed-bar coordinates.
        if source_ib_end_idx > source_ib_start_idx {
            if let Some(idx) = map(source_ib_end_idx - 1) {
                ov.ib_end_idx = idx.saturating_add(1);
            }
        } else if let Some(idx) = map(source_ib_end_idx) {
            ov.ib_end_idx = idx.saturating_add(1);
        }
        ov.session_end_idx = displayed.partition_point(|bar| bar.timestamp < ov.session_end_ts);
        if ov.session_end_idx == 0 && !displayed.is_empty() {
            ov.session_end_idx = 1;
        }
        if let Some(idx) = ov.first_break_up_idx.and_then(map) {
            ov.first_break_up_idx = Some(idx);
        }
        if let Some(idx) = ov.first_break_down_idx.and_then(map) {
            ov.first_break_down_idx = Some(idx);
        }
    }
}

/// Computes IB overlays for `study` over 5m `bars` using the first
/// `ib_bars` bars (clamped to `1..=25`) of each session.
///
/// - When `is_offline_fixture` is true or `study` is illustrative (June), builds
///   overlays cleanly from the study's `SessionRow` fixture data.
/// - Live computations always use 5m bars, regardless of display timeframe.
/// - On live 5m bars, locates each DST-aware UTC session window, delegates to
///   `bajang_core::studies::measure_ib12` when `ib_bars == 12` with post-IB bars,
///   and uses the same integer-unit rules for all other `ib_bars` values.
pub fn compute_overlays(
    study: &Study,
    timeframe: Timeframe,
    bars: &[Bar],
    is_offline_fixture: bool,
    ib_bars: usize,
) -> OverlayComputation {
    let ib_bars = clamp_ib_bars(ib_bars);
    let is_illustrative = study.provenance_kind == "illustrative";
    let asian_range = study.study_key == "asian-range";

    if is_illustrative || is_offline_fixture {
        return compute_fixture_overlays(study, bars, is_illustrative);
    }

    if !matches!(timeframe, Timeframe::M5 | Timeframe::M15 | Timeframe::H1) {
        return OverlayComputation {
            overlays: Vec::new(),
            status_chip: Some(format!("IB{ib_bars} overlays use 5m bars")),
            is_illustrative: false,
        };
    }

    if !asian_range && bars.len() < ib_bars {
        return OverlayComputation {
            overlays: Vec::new(),
            status_chip: Some(format!("Need {ib_bars}+ 5m bars for IB{ib_bars}")),
            is_illustrative: false,
        };
    }

    let style = study_style(study);
    if study.provenance_kind == "illustrative" {
        return compute_fixture_overlays(study, bars, true);
    }

    // Partition bars by UTC day index.
    let mut day_runs: Vec<(i64, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bars.len() {
        let day = bars[i].timestamp.div_euclid(86_400);
        let start = i;
        i += 1;
        while i < bars.len() && bars[i].timestamp.div_euclid(86_400) == day {
            i += 1;
        }
        day_runs.push((day, start, i));
    }

    let latest_day = day_runs.last().map(|d| d.0).unwrap_or(0);
    let local_label = study_session_local_label(study);
    let latest_start_min = study_session_start_utc_minutes(study, latest_day);

    let mut overlays = Vec::new();
    let mut saw_partial_session = false;

    for (day, run_start, run_end) in day_runs {
        // Live studies only anchor to weekday trading sessions. Keep fixture
        // handling above unchanged so illustrative June data remains intact.
        let weekday = (day + 4).rem_euclid(7);
        if weekday == 6 || weekday == 0 {
            continue;
        }
        let Some(start_min) = study_session_start_utc_minutes(study, day) else {
            continue;
        };
        // Locate the first bar at the study's DST-aware UTC session start minute.
        let mut session_start = None;
        for (idx, bar) in bars.iter().enumerate().take(run_end).skip(run_start) {
            let secs = bar.timestamp.rem_euclid(86_400);
            let min_of_day = secs / 60;
            if min_of_day == start_min {
                session_start = Some(idx);
                break;
            }
        }
        let Some(ib_start_idx) = session_start else {
            continue;
        };

        let close_ts = new_york_close_utc(day);
        let ib_end_idx = if asian_range {
            let (_, asian_close) = bajang_core::sessions::session_pair_bounds_utc(
                bajang_core::sessions::SessionPair::AsianSession,
                day,
            );
            (ib_start_idx..run_end)
                .find(|idx| bars[*idx].timestamp >= asian_close)
                .unwrap_or(run_end)
        } else {
            ib_start_idx.saturating_add(ib_bars)
        };
        let close_idx = (ib_start_idx..run_end)
            .find(|idx| bars[*idx].timestamp >= close_ts)
            .unwrap_or(run_end);
        let bounded_close_ts = bars
            .get(close_idx)
            .map(|bar| bar.timestamp)
            .unwrap_or_else(|| bars[run_end - 1].timestamp + 300)
            .min(close_ts);
        let range_bars = ib_end_idx.saturating_sub(ib_start_idx);
        let session_len = close_idx - ib_start_idx;
        if (!asian_range && session_len < ib_bars) || range_bars == 0 || range_bars > session_len {
            saw_partial_session = true;
            continue;
        }

        let sample_price = bars[ib_start_idx].close;
        let digits = effective_price_digits(study.price_digits, sample_price);
        let scale = 10f64.powi(digits as i32);

        let session_bars = &bars[ib_start_idx..close_idx];
        let pairs: Vec<(i64, i64)> = session_bars
            .iter()
            .map(|b| (to_price_units(b.high, scale), to_price_units(b.low, scale)))
            .collect();

        let range_count = if asian_range { range_bars } else { ib_bars };
        let ib_high_u = pairs[..range_count].iter().map(|p| p.0).max().unwrap_or(0);
        let ib_low_u = pairs[..range_count].iter().map(|p| p.1).min().unwrap_or(0);
        let (half_ext_up, half_ext_down) = half_extensions_from_units(ib_high_u, ib_low_u, scale);

        // When ib_bars == 12 with non-empty post-IB bars, reuse
        // `bajang_core::studies::measure_ib12` for exact IB High/Low levels and
        // 0.5x extension reach (leaving `measure_ib12` untouched). Live break
        // markers and outcome classification ALWAYS use close-confirmed breaks.
        let (ib_high, ib_low, reached_half_ib_ext) =
            if !asian_range && ib_bars == IB_BARS && pairs.len() > IB_BARS {
                let m = measure_ib12(&pairs, digits);
                (m.ib_high, m.ib_low, m.reached_half_ib_ext)
            } else if pairs.len() == range_count {
                (ib_high_u as f64 / scale, ib_low_u as f64 / scale, false)
            } else {
                let later = &pairs[range_count..];
                let post_high_u = later.iter().map(|p| p.0).max().unwrap_or(ib_high_u);
                let post_low_u = later.iter().map(|p| p.1).min().unwrap_or(ib_low_u);
                let width = (ib_high_u as i128) - (ib_low_u as i128);
                let up_reach = (post_high_u as i128) - (ib_high_u as i128);
                let dn_reach = (ib_low_u as i128) - (post_low_u as i128);
                let reached_half_ib_ext = 2 * up_reach.max(dn_reach) >= width;
                (
                    ib_high_u as f64 / scale,
                    ib_low_u as f64 / scale,
                    reached_half_ib_ext,
                )
            };

        let (outcome, first_break_up_idx, first_break_down_idx) = detect_close_breaks(
            session_bars,
            range_count,
            ib_high_u,
            ib_low_u,
            ib_start_idx,
            scale,
        );

        overlays.push(IbOverlay {
            date: iso_date_from_day(day),
            study_label: style.short_name,
            is_fixture: false,
            ib_start_idx,
            ib_end_idx: ib_start_idx + range_count,
            session_end_idx: close_idx,
            session_end_ts: bounded_close_ts,
            ib_high,
            ib_low,
            half_ext_up,
            half_ext_down,
            outcome,
            reached_half_ib_ext,
            first_break_up_idx,
            first_break_down_idx,
        });
    }

    let status_chip = if overlays.is_empty() {
        let utc_suffix = latest_start_min
            .map(|m| format!(" ({:02}:{:02} UTC)", m / 60, m % 60))
            .unwrap_or_default();
        if saw_partial_session {
            Some(format!(
                "{} {local_label}{utc_suffix} has <{ib_bars} IB bars",
                style.short_name
            ))
        } else {
            Some(format!(
                "No {} {local_label}{utc_suffix} session in bars",
                style.short_name
            ))
        }
    } else {
        None
    };

    OverlayComputation {
        overlays,
        status_chip,
        is_illustrative: false,
    }
}

/// Formats a compact active-study badge for the chart header.
pub fn format_header_badge(
    study: &Study,
    computation: &OverlayComputation,
    ib_bars: usize,
    format_price_fn: impl Fn(f64) -> String,
) -> String {
    let ib_bars = clamp_ib_bars(ib_bars);
    let style = study_style(study);
    let Some(ov) = computation.latest() else {
        if study.study_key == "asian-range" {
            return "Asian Range".to_string();
        }
        return format!("{} IB{ib_bars}", style.short_name);
    };
    let outcome_label = match ov.outcome {
        Outcome::SingleUp => "Single Up",
        Outcome::SingleDown => "Single Down",
        Outcome::DoubleBreak => "Double Break",
        Outcome::NoBreak => "No Break",
        Outcome::Excluded => "Excluded",
    };
    if study.study_key == "asian-range" {
        return format!(
            "Asian Range · H {} · L {} · {}",
            format_price_fn(ov.ib_high),
            format_price_fn(ov.ib_low),
            outcome_label
        );
    }
    format!(
        "{} IB{ib_bars} · H {} · L {} · {}",
        style.short_name,
        format_price_fn(ov.ib_high),
        format_price_fn(ov.ib_low),
        outcome_label
    )
}

// --------------------------------------------------------- gpui rendering ---

/// Collects visible overlay levels that should be considered when framing the
/// chart's y-axis so candlesticks remain legible.
pub fn visible_overlay_levels(
    overlays: &[IbOverlay],
    visible_range: &std::ops::Range<usize>,
    toggles: &OverlayToggles,
) -> Vec<f64> {
    if !toggles.ib_levels && !toggles.session_box && toggles.levels.is_empty() {
        return Vec::new();
    }
    let mut levels = Vec::new();
    for ov in overlays {
        if ov.session_end_idx <= visible_range.start || ov.ib_start_idx >= visible_range.end {
            continue;
        }
        if toggles.ib_levels || toggles.session_box {
            levels.push(ov.ib_high);
            levels.push(ov.ib_low);
        }
        levels.extend(selected_overlay_prices(ov, toggles.levels));
    }
    levels
}

/// Kind of an optional IB overlay level used for consistent coloring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayLevelKind {
    Quadrant,
    BullExt,
    BearExt,
}

/// A labeled, color-classified IB quadrant or extension level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayLevelEntry {
    pub label: &'static str,
    pub price: f64,
    pub kind: OverlayLevelKind,
}

/// Returns only selected quadrant and extension entries for an IB overlay,
/// with quadrants anchored strictly from `IBL = 0` up to `IBH = 1`.
pub fn selected_overlay_entries(ov: &IbOverlay, levels: OverlayLevels) -> Vec<OverlayLevelEntry> {
    let width = ov.ib_high - ov.ib_low;
    let mut entries = Vec::with_capacity(levels.active_count() * 2);
    for (enabled, label, fraction) in [
        (levels.quad_25, "0.25", 0.25),
        (levels.quad_50, "0.50", 0.50),
        (levels.quad_75, "0.75", 0.75),
    ] {
        if enabled {
            entries.push(OverlayLevelEntry {
                label,
                price: ov.ib_low + width * fraction,
                kind: OverlayLevelKind::Quadrant,
            });
        }
    }
    for (enabled, up_label, down_label, multiple) in [
        (levels.ext_05, "+0.5R", "-0.5R", 0.5),
        (levels.ext_10, "+1.0R", "-1.0R", 1.0),
        (levels.ext_15, "+1.5R", "-1.5R", 1.5),
        (levels.ext_20, "+2.0R", "-2.0R", 2.0),
    ] {
        if enabled {
            if multiple == 0.5 {
                entries.push(OverlayLevelEntry {
                    label: up_label,
                    price: ov.half_ext_up,
                    kind: OverlayLevelKind::BullExt,
                });
                entries.push(OverlayLevelEntry {
                    label: down_label,
                    price: ov.half_ext_down,
                    kind: OverlayLevelKind::BearExt,
                });
            } else {
                entries.push(OverlayLevelEntry {
                    label: up_label,
                    price: ov.ib_high + width * multiple,
                    kind: OverlayLevelKind::BullExt,
                });
                entries.push(OverlayLevelEntry {
                    label: down_label,
                    price: ov.ib_low - width * multiple,
                    kind: OverlayLevelKind::BearExt,
                });
            }
        }
    }
    entries
}

/// Returns only selected quadrant and extension prices for an IB overlay.
pub fn selected_overlay_prices(ov: &IbOverlay, levels: OverlayLevels) -> Vec<f64> {
    selected_overlay_entries(ov, levels)
        .into_iter()
        .map(|entry| entry.price)
        .collect()
}

/// Paints a horizontal dashed line inside `[x_start, x_end]`.
// Dash geometry scalars are distinct paint inputs; a params struct would not
// simplify the call sites.
#[allow(clippy::too_many_arguments)]
pub fn paint_dashed_hline(
    window: &mut Window,
    x_start: f32,
    x_end: f32,
    y: f32,
    thickness: f32,
    dash_w: f32,
    gap_w: f32,
    color: Rgba,
) {
    let mut x = x_start;
    while x < x_end {
        let seg_w = (x_end - x).min(dash_w);
        window.paint_quad(fill(
            Bounds::new(point(px(x), px(y)), size(px(seg_w), px(thickness))),
            color,
        ));
        x += dash_w + gap_w;
    }
}

/// Paints the subtle Session Box rectangles BEHIND candlesticks.
// Plot-geometry scalars are distinct paint inputs; a params struct would not
// simplify the call sites.
#[allow(clippy::too_many_arguments)]
pub fn paint_session_boxes(
    window: &mut Window,
    overlays: &[IbOverlay],
    visible_range: &std::ops::Range<usize>,
    toggles: &OverlayToggles,
    style: &StudyOverlayStyle,
    plot_left: f32,
    plot_width: f32,
    slot_w: f32,
    price_to_y: impl Fn(f64) -> f32,
    plot_top: f32,
    price_area_h: f32,
) {
    if !toggles.session_box {
        return;
    }
    let plot_right = plot_left + plot_width;
    let plot_bottom = plot_top + price_area_h;

    for ov in overlays {
        if ov.ib_end_idx <= visible_range.start || ov.ib_start_idx >= visible_range.end {
            continue;
        }
        let vis_start = ov.ib_start_idx.saturating_sub(visible_range.start);
        let vis_end = ov
            .ib_end_idx
            .saturating_sub(visible_range.start)
            .min(visible_range.len());
        let x1 = (plot_left + vis_start as f32 * slot_w).clamp(plot_left, plot_right);
        let x2 = (plot_left + vis_end as f32 * slot_w).clamp(plot_left, plot_right);
        if x2 <= x1 {
            continue;
        }
        let ov_style = style_for_overlay(style, ov.study_label);
        let y_top = price_to_y(ov.ib_high).clamp(plot_top, plot_bottom);
        let y_bot = price_to_y(ov.ib_low).clamp(plot_top, plot_bottom);
        let box_h = (y_bot - y_top).abs().max(2.0);
        let box_y = y_top.min(y_bot);

        // Filled region
        window.paint_quad(fill(
            Bounds::new(point(px(x1), px(box_y)), size(px(x2 - x1), px(box_h))),
            ov_style.box_fill,
        ));
        // Subtle top/bottom/side edges
        window.paint_quad(fill(
            Bounds::new(point(px(x1), px(box_y)), size(px(x2 - x1), px(1.0))),
            ov_style.box_border,
        ));
        window.paint_quad(fill(
            Bounds::new(
                point(px(x1), px(box_y + box_h - 1.0)),
                size(px(x2 - x1), px(1.0)),
            ),
            ov_style.box_border,
        ));
        window.paint_quad(fill(
            Bounds::new(point(px(x1), px(box_y)), size(px(1.0), px(box_h))),
            ov_style.box_border,
        ));
        window.paint_quad(fill(
            Bounds::new(point(px(x2 - 1.0), px(box_y)), size(px(1.0), px(box_h))),
            ov_style.box_border,
        ));
    }
}

/// Paints IB High/Low lines, 0.5x extension lines, break markers, and right-axis
/// level tags OVER candlesticks.
#[allow(clippy::too_many_arguments)]
pub fn paint_overlay_lines_and_markers(
    window: &mut Window,
    cx: &mut App,
    overlays: &[IbOverlay],
    visible_range: &std::ops::Range<usize>,
    visible_bars: &[Bar],
    toggles: &OverlayToggles,
    style: &StudyOverlayStyle,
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

    let mut latest_visible: Option<&IbOverlay> = None;

    for ov in overlays {
        if ov.session_end_idx <= visible_range.start || ov.ib_start_idx >= visible_range.end {
            continue;
        }
        latest_visible = Some(ov);
        let ov_style = style_for_overlay(style, ov.study_label);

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

        // Crisp IB High / Low solid lines
        if toggles.ib_levels {
            for level in [ov.ib_high, ov.ib_low] {
                let y = price_to_y(level);
                if y >= plot_top && y <= plot_bottom {
                    window.paint_quad(fill(
                        Bounds::new(point(px(x1), px(y - 0.5)), size(px(x2 - x1), px(1.5))),
                        ov_style.accent,
                    ));
                }
            }
        }

        // Break markers at the first upside/downside break candle
        if toggles.break_markers {
            if let Some(up_abs) = ov.first_break_up_idx {
                if visible_range.contains(&up_abs) {
                    let vis_i = up_abs - visible_range.start;
                    let cx_pos = plot_left + (vis_i as f32 + 0.5) * slot_w;
                    let bar_high = visible_bars[vis_i].high;
                    let y = (price_to_y(bar_high) - 9.0).clamp(plot_top + 2.0, plot_bottom - 6.0);
                    window.paint_quad(fill(
                        Bounds::new(point(px(cx_pos - 4.0), px(y - 4.0)), size(px(8.0), px(8.0))),
                        UP_FG,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(px(cx_pos - 2.0), px(y - 2.0)), size(px(4.0), px(4.0))),
                        c(0x0b0e14),
                    ));
                }
            }
            if let Some(dn_abs) = ov.first_break_down_idx {
                if visible_range.contains(&dn_abs) {
                    let vis_i = dn_abs - visible_range.start;
                    let cx_pos = plot_left + (vis_i as f32 + 0.5) * slot_w;
                    let bar_low = visible_bars[vis_i].low;
                    let y = (price_to_y(bar_low) + 9.0).clamp(plot_top + 6.0, plot_bottom - 2.0);
                    window.paint_quad(fill(
                        Bounds::new(point(px(cx_pos - 4.0), px(y - 4.0)), size(px(8.0), px(8.0))),
                        DOWN_FG,
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(px(cx_pos - 2.0), px(y - 2.0)), size(px(4.0), px(4.0))),
                        c(0x0b0e14),
                    ));
                }
            }
        }
    }

    // Subtle right-axis price tags for the active (latest visible) overlay
    if toggles.ib_levels {
        if let Some(ov) = latest_visible {
            let ov_style = style_for_overlay(style, ov.study_label);
            for (tag, price) in [("IBH", ov.ib_high), ("IBL", ov.ib_low)] {
                let y = price_to_y(price);
                if y < plot_top || y > plot_bottom {
                    continue;
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_right + 1.0), px(y - 7.0)),
                        size(px(price_axis_width - 2.0), px(14.0)),
                    ),
                    ov_style.badge_bg,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(plot_right + 1.0), px(y - 7.0)),
                        size(px(2.0), px(14.0)),
                    ),
                    ov_style.accent,
                ));
                let text = SharedString::from(format!("{tag} {}", format_price_fn(price)));
                let run = TextRun {
                    len: text.len(),
                    font: font("sans-serif"),
                    color: ov_style.accent.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(text, px(9.5), &[run], None);
                let _ = line.paint(
                    point(px(plot_right + 6.0), px(y - 5.5)),
                    px(12.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }
}

/// Paints individually selected quadrants and IB width extensions with
/// universal `0.75 / 0.50 / 0.25` labels and Green/Maroon extension colors.
#[allow(clippy::too_many_arguments)]
pub fn paint_selected_overlay_levels(
    window: &mut Window,
    cx: &mut App,
    overlays: &[IbOverlay],
    visible_range: &std::ops::Range<usize>,
    levels: OverlayLevels,
    style: &StudyOverlayStyle,
    plot_left: f32,
    plot_width: f32,
    plot_top: f32,
    price_area_h: f32,
    price_axis_width: f32,
    slot_w: f32,
    price_to_y: impl Fn(f64) -> f32,
) {
    if levels.is_empty() {
        return;
    }
    let right = plot_left + plot_width;
    let bottom = plot_top + price_area_h;
    let mut latest_visible: Option<&IbOverlay> = None;
    for ov in overlays {
        if ov.session_end_idx <= visible_range.start || ov.ib_start_idx >= visible_range.end {
            continue;
        }
        latest_visible = Some(ov);
        let start = ov.ib_start_idx.saturating_sub(visible_range.start);
        let end = ov
            .session_end_idx
            .saturating_sub(visible_range.start)
            .min(visible_range.len());
        let x1 = (plot_left + start as f32 * slot_w).clamp(plot_left, right);
        let x2 = (plot_left + end as f32 * slot_w).clamp(plot_left, right);
        if x2 <= x1 {
            continue;
        }
        let ov_style = style_for_overlay(style, ov.study_label);
        for entry in selected_overlay_entries(ov, levels) {
            let y = price_to_y(entry.price);
            if y >= plot_top && y <= bottom {
                let (dash, color) = match entry.kind {
                    OverlayLevelKind::Quadrant => (3.0, with_alpha(ov_style.ext_color, 0.40)),
                    OverlayLevelKind::BullExt => (6.0, with_alpha(UP_FG, 0.75)),
                    OverlayLevelKind::BearExt => (6.0, with_alpha(MAROON, 0.85)),
                };
                paint_dashed_hline(window, x1, x2, y, 1.0, dash, 4.0, color);
            }
        }
    }

    if let Some(ov) = latest_visible {
        for entry in selected_overlay_entries(ov, levels) {
            let y = price_to_y(entry.price);
            if y < plot_top || y > bottom {
                continue;
            }
            let fg = match entry.kind {
                OverlayLevelKind::Quadrant => NEUTRAL_FG,
                OverlayLevelKind::BullExt => UP_FG,
                OverlayLevelKind::BearExt => MAROON,
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(px(right + 1.0), px(y - 6.5)),
                    size(px(price_axis_width - 2.0), px(13.0)),
                ),
                with_alpha(c(0x171b24), 0.90),
            ));
            window.paint_quad(fill(
                Bounds::new(
                    point(px(right + 1.0), px(y - 6.5)),
                    size(px(2.0), px(13.0)),
                ),
                fg,
            ));
            let text = SharedString::from(entry.label);
            let run = TextRun {
                len: text.len(),
                font: font("sans-serif"),
                color: fg.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(text, px(9.5), &[run], None);
            let _ = line.paint(
                point(px(right + 6.0), px(y - 5.0)),
                px(11.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

// -------------------------------------------------------------- gold box ---

/// Pre-London Gold Box fixed rule parameters (NY+7 DST-aware server time).
pub const GOLD_BOX_START_LABEL: &str = "03:05";
pub const GOLD_BOX_END_LABEL: &str = "06:05";
pub const GOLD_BOX_EXIT_LABEL: &str = "18:55";
pub const GOLD_BOX_STOP_PCT: f64 = 1.0;

/// Returns `true` for all symbols (visual Gold Box template can be placed on any ticker).
#[allow(dead_code)]
pub fn is_xauusd_symbol(symbol: &str) -> bool {
    symbol.trim().eq_ignore_ascii_case("XAUUSD")
}

/// Converts a single NY+7 wall-clock timestamp `(hour, minute)` on `utc_day`
/// to UTC using its own DST offset against `America/New_York` transition rules.
///
/// Winter (EST, UTC-5) -> NY+7 = UTC+2; Summer (EDT, UTC-4) -> NY+7 = UTC+3.
fn ny_plus_7_wall_to_utc(utc_day: i64, hour: i64, minute: i64) -> i64 {
    let (year, _, _) = civil_from_days(utc_day);
    let wall_ts = utc_day * 86_400 + (hour * 60 + minute) * 60;
    let ts_edt = wall_ts - 3 * 3_600;
    if is_us_dst(year, ts_edt) {
        ts_edt
    } else {
        wall_ts - 2 * 3_600
    }
}

/// Computes `(box_start_utc, box_end_utc, exit_utc)` for the given UTC day in
/// DST-aware NY+7 server time, resolving each wall-clock timestamp individually:
/// - `03:05–06:05` pre-London amber box
/// - `18:55` server time-exit marker
///
/// Winter (EST, UTC-5) -> NY+7 = UTC+2; Summer (EDT, UTC-4) -> NY+7 = UTC+3.
pub fn gold_box_bounds_utc(utc_day: i64) -> (i64, i64, i64) {
    let box_start = ny_plus_7_wall_to_utc(utc_day, 3, 5);
    let box_end = ny_plus_7_wall_to_utc(utc_day, 6, 5);
    let exit_ts = ny_plus_7_wall_to_utc(utc_day, 18, 55);
    (box_start, box_end, exit_ts)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GoldBoxWindow {
    pub utc_day: i64,
    pub start_idx: usize,
    pub end_idx: usize,
    pub exit_idx: Option<usize>,
    pub high: f64,
    pub low: f64,
    pub stop_ref_pct: f64,
}

/// Computes daily `03:05–06:05` NY+7 pre-London Gold Box windows from bar data
/// in a single O(N) pass over chronologically ordered bars.
pub fn compute_gold_box_windows(bars: &[Bar]) -> Vec<GoldBoxWindow> {
    if bars.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < bars.len() {
        let utc_day = bars[i].timestamp.div_euclid(86_400);
        let run_start = i;
        i += 1;
        while i < bars.len() && bars[i].timestamp.div_euclid(86_400) == utc_day {
            i += 1;
        }
        let (box_start, box_end, exit_ts) = gold_box_bounds_utc(utc_day);
        let mut start_idx: Option<usize> = None;
        let mut end_idx: Option<usize> = None;
        let mut high = f64::NEG_INFINITY;
        let mut low = f64::INFINITY;
        let mut exit_idx: Option<usize> = None;
        for (idx, bar) in bars.iter().enumerate().take(i).skip(run_start) {
            if bar.timestamp >= box_start && bar.timestamp < box_end {
                if start_idx.is_none() {
                    start_idx = Some(idx);
                }
                end_idx = Some(idx);
                if bar.high > high {
                    high = bar.high;
                }
                if bar.low < low {
                    low = bar.low;
                }
            } else if bar.timestamp >= box_end && bar.timestamp <= exit_ts {
                exit_idx = Some(idx);
            }
        }
        if let (Some(s), Some(e)) = (start_idx, end_idx) {
            if high.is_finite() && low.is_finite() {
                out.push(GoldBoxWindow {
                    utc_day,
                    start_idx: s,
                    end_idx: e,
                    exit_idx,
                    high,
                    low,
                    stop_ref_pct: GOLD_BOX_STOP_PCT,
                });
            }
        }
    }
    out
}

/// Returns the contiguous slice of Gold Box windows whose box body or
/// `18:55` exit marker intersects `[vis_start, vis_end)`. When the final
/// window has `exit_idx == None` (an in-progress day before `18:55` NY+7), it
/// remains visible through the right edge of the viewport so its dashed
/// High/Low rays stay pinned to `origin_x` after the box body scrolls off.
///
/// Assumes `boxes` is sorted chronologically and non-overlapping (as produced
/// by [`compute_gold_box_windows`]).
pub fn visible_gold_box_windows(
    boxes: &[GoldBoxWindow],
    vis_start: usize,
    vis_end: usize,
) -> &[GoldBoxWindow] {
    if boxes.is_empty() || vis_start >= vis_end {
        return &[];
    }
    let last_idx = boxes.len() - 1;
    let first = boxes.partition_point(|bx| bx.exit_idx.unwrap_or(bx.end_idx) < vis_start);
    let first = if first == boxes.len() && boxes[last_idx].exit_idx.is_none() {
        last_idx
    } else {
        first
    };
    let len = boxes[first..].partition_point(|bx| bx.start_idx < vis_end);
    &boxes[first..first + len]
}

/// Computed horizontal draw spans for a single Gold Box window clipped to the
/// visible plot bounds `[origin_x, origin_x + width]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GoldBoxDrawGeometry {
    /// Visible box body horizontal span `[x0, x1]`, if any bar of the box is in view.
    pub box_span: Option<(f32, f32)>,
    /// Visible dashed High/Low ray horizontal span `[lx0, lx1]`, if post-box bars are in view.
    pub ray_span: Option<(f32, f32)>,
    /// Center x-coordinate of the vertical `18:55` NY+7 exit line, if in view.
    pub exit_x: Option<f32>,
}

/// Computes clipped horizontal draw geometry for `bx` against `[vis_start, vis_start + vis_len)`.
///
/// Dashed High/Low rays remain pinned to `origin_x` even after the box body
/// (`bx.end_idx`) scrolls off the left edge, all the way until `bx.exit_idx`
/// exits the viewport (or to the right edge when `exit_idx` is `None`).
pub fn gold_box_draw_geometry(
    bx: &GoldBoxWindow,
    vis_start: usize,
    vis_len: usize,
    origin_x: f32,
    width: f32,
) -> GoldBoxDrawGeometry {
    if vis_len == 0 || width <= 0.0 {
        return GoldBoxDrawGeometry {
            box_span: None,
            ray_span: None,
            exit_x: None,
        };
    }
    let vis_end = vis_start + vis_len;
    let slot_w = width / vis_len as f32;
    let plot_right = origin_x + width;
    let last_vis_idx = vis_end.saturating_sub(1);

    let clipped_start = bx.start_idx.max(vis_start);
    let clipped_end = bx.end_idx.min(last_vis_idx);
    let (box_span, lx0) = if clipped_start <= clipped_end {
        let x0 = (origin_x + (clipped_start - vis_start) as f32 * slot_w).clamp(origin_x, plot_right);
        let x1 = (origin_x + (clipped_end - vis_start + 1) as f32 * slot_w).clamp(origin_x, plot_right);
        (Some((x0, x1)), x1)
    } else if bx.end_idx < vis_start {
        // Box body scrolled completely off the left edge; pin rays to plot_left.
        (None, origin_x)
    } else {
        (None, plot_right)
    };

    // Extend dashed box high/low lines until the 18:55 exit marker (or visible edge).
    let ray_span = bx
        .exit_idx
        .or(Some(last_vis_idx))
        .filter(|_| bx.end_idx < last_vis_idx || clipped_start <= clipped_end)
        .and_then(|end_idx| {
            let ext_end_idx = end_idx.min(last_vis_idx);
            if ext_end_idx < vis_start {
                return None;
            }
            let lx1 = (origin_x + (ext_end_idx - vis_start + 1) as f32 * slot_w)
                .clamp(origin_x, plot_right);
            (lx1 > lx0).then_some((lx0, lx1))
        });

    let exit_x = bx.exit_idx.and_then(|ex| {
        (ex >= vis_start && ex < vis_end)
            .then(|| origin_x + (ex - vis_start) as f32 * slot_w + slot_w * 0.5)
    });

    GoldBoxDrawGeometry {
        box_span,
        ray_span,
        exit_x,
    }
}

/// Computes the valid positive finite range (`high - low`) of a Gold Box window.
fn gold_box_valid_range(bx: &GoldBoxWindow) -> Option<f64> {
    let range = bx.high - bx.low;
    (bx.high.is_finite() && bx.low.is_finite() && range.is_finite() && range > 0.0).then_some(range)
}

/// Returns the `(25%, 50%, 75%)` quadrant price levels inside a Gold Box range:
/// `low + 0.25 * range`, `low + 0.50 * range`, `low + 0.75 * range`.
///
/// Returns `None` for degenerate/zero-range, inverted, or non-finite windows.
pub fn gold_box_quadrants(bx: &GoldBoxWindow) -> Option<[(f64, &'static str); 3]> {
    let range = gold_box_valid_range(bx)?;
    Some([
        (bx.low + 0.25 * range, "25%"),
        (bx.low + 0.50 * range, "50%"),
        (bx.low + 0.75 * range, "75%"),
    ])
}

/// Returns enabled upside/downside Gold Box extension levels using the exact
/// same `OverlayLevels` toggles and multipliers as IB studies (`0.5R`, `1.0R`,
/// `1.5R`, `2.0R`), with zero heap allocation.
///
/// Upside levels are `high + range * mult`; downside levels are `low - range * mult`.
/// Returns all `None` entries for degenerate/zero-range, inverted, or non-finite windows.
pub fn gold_box_extensions(
    bx: &GoldBoxWindow,
    levels: OverlayLevels,
) -> [Option<(f64, &'static str)>; 8] {
    let mut out = [None; 8];
    let Some(range) = gold_box_valid_range(bx) else {
        return out;
    };
    let mut i = 0;
    for (enabled, up_label, down_label, multiple) in [
        (levels.ext_05, "+0.5R", "-0.5R", 0.5),
        (levels.ext_10, "+1.0R", "-1.0R", 1.0),
        (levels.ext_15, "+1.5R", "-1.5R", 1.5),
        (levels.ext_20, "+2.0R", "-2.0R", 2.0),
    ] {
        if enabled {
            out[i] = Some((bx.high + range * multiple, up_label));
            out[i + 1] = Some((bx.low - range * multiple, down_label));
            i += 2;
        }
    }
    out
}

/// Paints amber pre-London Gold Box regions (`WARN_FG`), dashed high/low
/// reference lines, optional 25%/50%/75% quadrant rays, optional IB-matching
/// upside/downside extension rays, and vertical `18:55` NY+7 time-exit markers.
#[allow(clippy::too_many_arguments)]
pub fn paint_gold_boxes(
    boxes: &[GoldBoxWindow],
    vis_start: usize,
    vis_len: usize,
    origin_x: f32,
    width: f32,
    top: f32,
    height: f32,
    levels: OverlayLevels,
    price_to_y: impl Fn(f64) -> f32,
    window: &mut Window,
    cx: &mut App,
) {
    if boxes.is_empty() || vis_len == 0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    let vis_end = vis_start + vis_len;
    let visible_boxes = visible_gold_box_windows(boxes, vis_start, vis_end);
    if visible_boxes.is_empty() {
        return;
    }
    let bottom = top + height;
    let fill = with_alpha(WARN_FG, 0.14);
    let border = with_alpha(WARN_FG, 0.55);
    let line_color = with_alpha(WARN_FG, 0.85);
    let exit_color = with_alpha(WARN_FG, 0.55);
    let quad_mid_color = with_alpha(WARN_FG, 0.58);
    let quad_edge_color = with_alpha(WARN_FG, 0.34);
    let quad_mid_label = with_alpha(WARN_FG, 0.85);
    let quad_edge_label = with_alpha(WARN_FG, 0.60);
    let ext_line_color = with_alpha(WARN_FG, 0.48);
    let ext_label_color = with_alpha(WARN_FG, 0.72);
    let any_quad = levels.quad_25 || levels.quad_50 || levels.quad_75;
    let any_ext = levels.ext_05 || levels.ext_10 || levels.ext_15 || levels.ext_20;

    for bx in visible_boxes {
        let geom = gold_box_draw_geometry(bx, vis_start, vis_len, origin_x, width);
        let y_high = price_to_y(bx.high).clamp(top, bottom);
        let y_low = price_to_y(bx.low).clamp(top, bottom);

        if let Some((x0, x1)) = geom.box_span {
            let box_y = y_high.min(y_low);
            let box_h = (y_low - y_high).abs().max(1.0);
            window.paint_quad(quad(
                Bounds::new(
                    point(px(x0), px(box_y)),
                    size(px((x1 - x0).max(1.0)), px(box_h)),
                ),
                Corners::default(),
                fill,
                Edges::all(px(1.0)),
                border,
                BorderStyle::Solid,
            ));
        }

        if let Some((lx0, lx1)) = geom.ray_span {
            for y_line in [y_high, y_low] {
                paint_dashed_hline(window, lx0, lx1, y_line - 0.5, 1.0, 6.0, 4.0, line_color);
            }

            let box_h = (y_low - y_high).abs();
            let span_w = lx1 - lx0;

            if any_quad {
                if let Some(quads) = gold_box_quadrants(bx) {
                    let show_labels = span_w >= 38.0 && box_h >= 48.0;
                    let enabled = [levels.quad_25, levels.quad_50, levels.quad_75];
                    for (idx, (price, label)) in quads.into_iter().enumerate() {
                        if !enabled[idx] {
                            continue;
                        }
                        let y_q = price_to_y(price);
                        if y_q < top || y_q > bottom {
                            continue;
                        }
                        let is_mid = idx == 1;
                        let (dash_w, gap_w, color, label_color) = if is_mid {
                            (5.0, 4.0, quad_mid_color, quad_mid_label)
                        } else {
                            (3.0, 5.0, quad_edge_color, quad_edge_label)
                        };
                        paint_dashed_hline(window, lx0, lx1, y_q - 0.5, 1.0, dash_w, gap_w, color);

                        if show_labels {
                            let text = SharedString::from(label);
                            let run = TextRun {
                                len: text.len(),
                                font: font("sans-serif"),
                                color: label_color.into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped =
                                window
                                    .text_system()
                                    .shape_line(text, px(9.0), &[run], None);
                            let label_y = (y_q - 10.5).max(top + 1.0);
                            let _ = shaped.paint(
                                point(px(lx0 + 4.0), px(label_y)),
                                px(10.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }
                }
            }

            if any_ext {
                let show_ext_labels = span_w >= 38.0 && box_h >= 24.0;
                for (price, label) in gold_box_extensions(bx, levels).into_iter().flatten() {
                    let y_ext = price_to_y(price);
                    if y_ext < top || y_ext > bottom {
                        continue;
                    }
                    paint_dashed_hline(
                        window,
                        lx0,
                        lx1,
                        y_ext - 0.5,
                        1.0,
                        2.0,
                        4.0,
                        ext_line_color,
                    );

                    if show_ext_labels {
                        let text = SharedString::from(label);
                        let run = TextRun {
                            len: text.len(),
                            font: font("sans-serif"),
                            color: ext_label_color.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped =
                            window
                                .text_system()
                                .shape_line(text, px(9.0), &[run], None);
                        let label_y = (y_ext - 10.5).max(top + 1.0);
                        let _ = shaped.paint(
                            point(px(lx0 + 4.0), px(label_y)),
                            px(10.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
        }

        // Vertical dashed 18:55 NY+7 time-exit marker.
        if let Some(ex_x) = geom.exit_x {
            let mut y = top;
            while y < bottom {
                let seg_h = (bottom - y).min(5.0);
                window.paint_quad(gpui::fill(
                    Bounds::new(point(px(ex_x - 0.5), px(y)), size(px(1.0), px(seg_h))),
                    exit_color,
                ));
                y += 10.0;
            }
        }
    }
}

// ------------------------------------------------------------------ tests ---

#[cfg(test)]
mod tests {
    use super::*;
    use bajang_core::studies::{august_london_study, august_new_york_study, june_study};

    #[::core::prelude::v1::test]
    fn new_york_close_is_dst_aware() {
        let summer = days_from_civil(2026, 7, 15);
        let winter = days_from_civil(2026, 1, 15);
        assert_eq!(new_york_close_utc(summer), summer * 86_400 + 21 * 3_600);
        assert_eq!(new_york_close_utc(winter), winter * 86_400 + 22 * 3_600);
    }

    #[::core::prelude::v1::test]
    fn timestamp_maps_source_bar_into_containing_resampled_bar() {
        let displayed = vec![
            make_bar(0, 1., 1., 1., 1.),
            make_bar(900, 1., 1., 1., 1.),
            make_bar(1_800, 1., 1., 1., 1.),
        ];
        assert_eq!(timestamp_bar_index(1_200, &displayed), Some(1));
        assert_eq!(timestamp_bar_index(1_800, &displayed), Some(2));
    }

    #[::core::prelude::v1::test]
    fn overlay_mapping_keeps_exclusive_ib_end_and_maps_break_bucket() {
        let day_start = 1_785_715_200;
        let session_start = day_start + 7 * 3_600;
        let source: Vec<Bar> = (0..36)
            .map(|i| make_bar(session_start + i * 300, 1., 2., 0., 1.))
            .collect();
        let m15: Vec<Bar> = (0..12)
            .map(|i| make_bar(session_start + i * 900, 1., 2., 0., 1.))
            .collect();
        let h1: Vec<Bar> = (0..3)
            .map(|i| make_bar(session_start + i * 3_600, 1., 2., 0., 1.))
            .collect();
        let base_overlay = || IbOverlay {
            date: "2026-08-03".into(),
            study_label: "London",
            is_fixture: false,
            ib_start_idx: 0,
            ib_end_idx: 12,
            session_end_idx: 36,
            session_end_ts: session_start + 3_600,
            ib_high: 2.,
            ib_low: 0.,
            half_ext_up: 3.,
            half_ext_down: -1.,
            outcome: Outcome::SingleUp,
            reached_half_ib_ext: true,
            first_break_up_idx: Some(12),
            first_break_down_idx: None,
        };

        let mut m15_overlay = vec![base_overlay()];
        map_overlay_indices(&mut m15_overlay, &source, &m15);
        assert_eq!(m15_overlay[0].ib_start_idx, 0);
        assert_eq!(m15_overlay[0].ib_end_idx, 4);
        assert_eq!(m15_overlay[0].first_break_up_idx, Some(4));

        let mut h1_overlay = vec![base_overlay()];
        map_overlay_indices(&mut h1_overlay, &source, &h1);
        assert_eq!(h1_overlay[0].ib_start_idx, 0);
        assert_eq!(h1_overlay[0].ib_end_idx, 1);
        assert_eq!(h1_overlay[0].first_break_up_idx, Some(1));
    }

    #[::core::prelude::v1::test]
    fn london_and_new_york_overlays_can_coexist_and_end_at_ny_close() {
        let day = days_from_civil(2026, 8, 3);
        let mut bars = Vec::new();
        let start = day * 86_400 + 7 * 3_600;
        let end = day * 86_400 + 21 * 3_600;
        for ts in (start..=end).step_by(300) {
            bars.push(make_bar(ts, 100., 110., 90., 100.));
        }
        let london = compute_overlays(&august_london_study(), Timeframe::M5, &bars, false, 12);
        let ny = compute_overlays(&august_new_york_study(), Timeframe::M5, &bars, false, 12);
        assert_eq!(london.overlays.len(), 1);
        assert_eq!(ny.overlays.len(), 1);
        assert_eq!(london.overlays[0].study_label, "London");
        assert_eq!(ny.overlays[0].study_label, "New York");
        assert_ne!(
            style_for_overlay(&study_style(&august_london_study()), "London").accent,
            style_for_overlay(&study_style(&august_new_york_study()), "New York").accent
        );
        assert_eq!(london.overlays[0].session_end_ts, end);
        assert!(london.overlays[0].session_end_idx < bars.len());

        let missing_ny = compute_overlays(
            &august_new_york_study(),
            Timeframe::M5,
            &bars[..60],
            false,
            12,
        );
        assert!(missing_ny.overlays.is_empty());
        assert_eq!(
            compute_overlays(
                &august_london_study(),
                Timeframe::M5,
                &bars[..60],
                false,
                12
            )
            .overlays
            .len(),
            1
        );
    }

    #[::core::prelude::v1::test]
    fn overlay_level_defaults_and_draft_apply_semantics() {
        let defaults = OverlayToggles::default();
        assert!(!defaults.session_box);
        assert!(!defaults.ib_levels);
        assert!(!defaults.break_markers);
        assert!(defaults.levels.is_empty());
        assert_eq!(defaults.levels.active_count(), 0);

        let live = defaults.levels;
        let mut draft = live;
        draft.quad_50 = true;
        assert_eq!(live.active_count(), 0); // Cancel discards the draft.
        let applied = draft; // OK commits the draft.
        assert!(applied.quad_50);
        assert_eq!(applied.active_count(), 1);
    }

    #[::core::prelude::v1::test]
    fn selected_overlay_entries_use_universal_ibl_anchored_labels_and_kinds() {
        let ov = IbOverlay {
            date: "2026-08-03".into(),
            study_label: "London",
            is_fixture: false,
            ib_start_idx: 0,
            ib_end_idx: 12,
            session_end_idx: 36,
            session_end_ts: 3600,
            ib_high: 110.0,
            ib_low: 100.0,
            half_ext_up: 115.0,
            half_ext_down: 95.0,
            outcome: Outcome::SingleUp,
            reached_half_ib_ext: true,
            first_break_up_idx: Some(12),
            first_break_down_idx: None,
        };
        let levels = OverlayLevels {
            quad_25: true,
            quad_50: true,
            quad_75: true,
            ext_05: true,
            ext_10: true,
            ext_15: true,
            ext_20: true,
        };
        let entries = selected_overlay_entries(&ov, levels);
        let labels: Vec<&str> = entries.iter().map(|e| e.label).collect();
        assert_eq!(
            labels,
            vec![
                "0.25", "0.50", "0.75", "+0.5R", "-0.5R", "+1.0R", "-1.0R", "+1.5R", "-1.5R",
                "+2.0R", "-2.0R",
            ]
        );
        assert_eq!(entries[0].price, 102.5);
        assert_eq!(entries[0].kind, OverlayLevelKind::Quadrant);
        assert_eq!(entries[1].price, 105.0);
        assert_eq!(entries[2].price, 107.5);
        assert_eq!(entries[3].price, 115.0);
        assert_eq!(entries[3].kind, OverlayLevelKind::BullExt);
        assert_eq!(entries[4].price, 95.0);
        assert_eq!(entries[4].kind, OverlayLevelKind::BearExt);
        assert_eq!(entries[9].price, 130.0);
        assert_eq!(entries[10].price, 80.0);
    }

    #[::core::prelude::v1::test]
    fn bulk_overlay_level_toggles_select_partial_and_clear_all() {
        let mut levels = OverlayLevels {
            quad_50: true,
            ext_10: true,
            ..OverlayLevels::default()
        };
        levels.toggle_all_quadrants();
        assert!(levels.all_quadrants_selected());
        assert_eq!(
            (levels.ext_05, levels.ext_10, levels.ext_15, levels.ext_20),
            (false, true, false, false)
        );
        levels.toggle_all_quadrants();
        assert!(!levels.quad_25 && !levels.quad_50 && !levels.quad_75);

        levels.toggle_all_extensions();
        assert!(levels.all_extensions_selected());
        levels.toggle_all_extensions();
        assert!(!levels.ext_05 && !levels.ext_10 && !levels.ext_15 && !levels.ext_20);
    }

    #[::core::prelude::v1::test]
    fn bulk_overlay_level_toggles_are_independent() {
        let mut levels = OverlayLevels::default();
        levels.toggle_all_quadrants();
        assert!(levels.all_quadrants_selected());
        assert!(!levels.all_extensions_selected());
        levels.toggle_all_extensions();
        assert!(levels.all_quadrants_selected());
        assert!(levels.all_extensions_selected());
    }

    #[::core::prelude::v1::test]
    fn selected_overlay_prices_emit_only_checked_levels() {
        let ov = IbOverlay {
            date: "test".into(),
            study_label: "test",
            is_fixture: false,
            ib_start_idx: 0,
            ib_end_idx: 1,
            session_end_idx: 2,
            session_end_ts: 0,
            ib_high: 110.0,
            ib_low: 100.0,
            half_ext_up: 115.0,
            half_ext_down: 95.0,
            outcome: Outcome::NoBreak,
            reached_half_ib_ext: false,
            first_break_up_idx: None,
            first_break_down_idx: None,
        };
        let prices = selected_overlay_prices(
            &ov,
            OverlayLevels {
                quad_25: true,
                ext_15: true,
                ..OverlayLevels::default()
            },
        );
        assert_eq!(prices, vec![102.5, 125.0, 85.0]);
    }

    fn make_bar(ts: i64, open: f64, high: f64, low: f64, close: f64) -> Bar {
        Bar {
            timestamp: ts,
            open,
            high,
            low,
            close,
            volume: 100.0,
        }
    }

    #[::core::prelude::v1::test]
    fn asian_range_plots_all_layers_on_realistic_ny_to_ny_m5_bars() {
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        // USDJPY / XAUUSD feeds use a continuous M5 stream around the NY close.
        // November 19, 2026 is a weekday after the US DST transition, so the
        // full UTC trading day runs 22:00 on the 18th through 22:00 on the 19th.
        let day = days_from_civil(2026, 11, 19);
        let (asian_open, asian_close) = session_pair_bounds_utc(SessionPair::AsianSession, day);
        let ny_close = new_york_close_utc(day);
        let mut bars = Vec::new();
        let mut ts = ny_close - 86_400;
        while ts < ny_close {
            let (high, low, close) = if ts == asian_open + 2 * 3_600 {
                (1.20, 0.90, 1.0)
            } else if ts == asian_close {
                (1.30, 0.95, 1.25)
            } else {
                (1.05, 0.98, 1.0)
            };
            bars.push(make_bar(ts, 1.0, high, low, close));
            ts += 300;
        }
        let study = Study {
            study_key: "asian-range".into(),
            instrument: "FX".into(),
            session_name: "Asian Range".into(),
            timezone: "Asia/Tokyo".into(),
            cutoff_time: "09:00".into(),
            price_digits: 5,
            provenance_kind: "live",
            sessions: Vec::new(),
        };
        let comp = compute_overlays(&study, Timeframe::M5, &bars, false, DEFAULT_IB_BARS);
        let ov = comp.latest().expect("Asian session should compute");
        assert_eq!(bars.first().unwrap().timestamp, ny_close - 86_400);
        assert_eq!(bars.len(), 288);
        assert_eq!(bars[ov.ib_start_idx].timestamp, asian_open);
        assert_eq!(bars[ov.ib_end_idx].timestamp, asian_close);
        assert_eq!(ov.session_end_ts, ny_close);
        assert_eq!((ov.ib_high, ov.ib_low), (1.20, 0.90));
        assert_eq!(ov.first_break_up_idx, Some(ov.ib_end_idx));
        let levels = OverlayLevels {
            quad_25: true,
            quad_50: true,
            quad_75: true,
            ext_05: true,
            ..OverlayLevels::default()
        };
        assert_eq!(
            selected_overlay_prices(ov, levels),
            vec![0.975, 1.05, 1.125, 1.35, 0.75]
        );
        let toggles = OverlayToggles {
            session_box: true,
            ib_levels: true,
            break_markers: true,
            levels,
            half_ext: true,
            quadrants: true,
            ext_1x: false,
        };
        let visible = visible_overlay_levels(&comp.overlays, &(0..bars.len()), &toggles);
        assert!(visible.contains(&ov.ib_high) && visible.contains(&ov.ib_low));
        assert!(ov
            .first_break_up_idx
            .is_some_and(|idx| (0..bars.len()).contains(&idx)));
        assert!(ov.ib_end_idx > ov.ib_start_idx); // visible session box span
        assert_eq!(
            selected_overlay_prices(ov, levels).len(),
            5 // quadrants + both 0.5x extensions
        );
        assert!(
            format_header_badge(&study, &comp, DEFAULT_IB_BARS, |p| format!("{p:.2}"))
                .starts_with("Asian Range · H 1.20 · L 0.90")
        );
        assert_eq!(
            format_header_badge(
                &study,
                &OverlayComputation {
                    overlays: Vec::new(),
                    status_chip: None,
                    is_illustrative: false,
                },
                DEFAULT_IB_BARS,
                |p| format!("{p:.2}")
            ),
            "Asian Range"
        );
    }

    #[::core::prelude::v1::test]
    fn live_new_york_ib_skips_sunday_and_anchors_friday() {
        let ny = august_new_york_study();
        // 2026-08-07 is Friday; 2026-08-09 is Sunday.
        let mut bars = build_session_bars(4, 13, 30, 1.205, 1.200, &[]);
        bars.extend(build_session_bars(6, 13, 30, 1.300, 1.290, &[]));
        let computation = compute_overlays(&ny, Timeframe::M5, &bars, false, IB_BARS);
        assert_eq!(computation.overlays.len(), 1);
        assert_eq!(computation.latest().unwrap().date, "2026-08-07");
        assert_eq!(computation.latest().unwrap().ib_high, 2.2025);
    }

    fn day_ts(day_index: i64, hour: i64, minute: i64) -> i64 {
        // 2026-08-03T00:00:00Z + day_index * 86400 + hour * 3600 + minute * 60
        1_785_715_200 + day_index * 86_400 + hour * 3_600 + minute * 60
    }

    /// Builds a 5m session starting at `(hour, minute)` with `IB_BARS` bars
    /// inside `[low, high]`, followed by `post_bars` `(high, low, close)` tuples.
    fn build_session_bars_with_closes(
        day_index: i64,
        hour: i64,
        minute: i64,
        ib_high: f64,
        ib_low: f64,
        post_bars: &[(f64, f64, f64)],
    ) -> Vec<Bar> {
        let start = day_ts(day_index, hour, minute);
        let mid = (ib_high + ib_low) * 0.5;
        let mut bars = Vec::with_capacity(IB_BARS + post_bars.len());
        for i in 0..IB_BARS {
            let h = if i == 2 { ib_high } else { mid + 1.0 };
            let l = if i == 5 { ib_low } else { mid - 1.0 };
            bars.push(make_bar(start + (i as i64) * 300, mid, h, l, mid));
        }
        for (j, &(h, l, c)) in post_bars.iter().enumerate() {
            let ts = start + ((IB_BARS + j) as i64) * 300;
            bars.push(make_bar(ts, mid, h, l, c));
        }
        bars
    }

    /// Builds a 5m session starting at `(hour, minute)` with `IB_BARS` bars
    /// inside `[low, high]`, followed by `post_bars` `(high, low)` pairs.
    fn build_session_bars(
        day_index: i64,
        hour: i64,
        minute: i64,
        ib_high: f64,
        ib_low: f64,
        post_bars: &[(f64, f64)],
    ) -> Vec<Bar> {
        let with_closes: Vec<(f64, f64, f64)> = post_bars
            .iter()
            .map(|&(h, l)| (h, l, (h + l) * 0.5))
            .collect();
        build_session_bars_with_closes(day_index, hour, minute, ib_high, ib_low, &with_closes)
    }

    #[::core::prelude::v1::test]
    fn overlay_levels_match_measure_ib12_exactly() {
        let study = august_london_study();
        // 2026-08-03 is BST (UK DST): London 08:00 UK == 07:00 UTC
        let bars = build_session_bars(
            0,
            7,
            0,
            3618.20,
            3609.40,
            &[(3617.00, 3610.00), (3620.50, 3612.00), (3623.00, 3615.00)],
        );

        let scale = 10f64.powi(study.price_digits as i32);
        let pairs: Vec<(i64, i64)> = bars
            .iter()
            .map(|b| {
                (
                    (b.high * scale).round() as i64,
                    (b.low * scale).round() as i64,
                )
            })
            .collect();
        let expected = measure_ib12(&pairs, study.price_digits);

        let comp = compute_overlays(&study, Timeframe::M5, &bars, false, DEFAULT_IB_BARS);
        assert_eq!(comp.overlays.len(), 1);
        assert!(!comp.is_illustrative);
        assert!(comp.status_chip.is_none());

        let ov = &comp.overlays[0];
        assert!((ov.ib_high - expected.ib_high).abs() < 1e-9);
        assert!((ov.ib_low - expected.ib_low).abs() < 1e-9);
        assert_eq!(ov.outcome, expected.outcome);
        assert_eq!(ov.reached_half_ib_ext, expected.reached_half_ib_ext);
        assert_eq!(ov.ib_start_idx, 0);
        assert_eq!(ov.ib_end_idx, IB_BARS);
        assert_eq!(ov.session_end_idx, bars.len());
        // Width = 8.80, 0.5x = 4.40 -> up = 3622.60, down = 3605.00
        assert!((ov.half_ext_up - 3622.60).abs() < 1e-9);
        assert!((ov.half_ext_down - 3605.00).abs() < 1e-9);
    }

    #[::core::prelude::v1::test]
    fn london_and_new_york_select_distinct_utc_windows() {
        // 2026-08-03 is summer DST: London 07:00 UTC (BST), New York 13:30 UTC (EDT).
        let mut bars =
            build_session_bars_with_closes(0, 7, 0, 3610.0, 3600.0, &[(3612.0, 3602.0, 3611.2)]);
        bars.extend(build_session_bars_with_closes(
            0,
            13,
            30,
            3650.0,
            3635.0,
            &[(3648.0, 3630.0, 3633.5)],
        ));

        let london = august_london_study();
        let ny = august_new_york_study();

        let london_comp = compute_overlays(&london, Timeframe::M5, &bars, false, DEFAULT_IB_BARS);
        assert_eq!(london_comp.overlays.len(), 1);
        assert_eq!(london_comp.overlays[0].ib_start_idx, 0);
        assert!((london_comp.overlays[0].ib_high - 3610.0).abs() < 1e-9);
        assert_eq!(london_comp.overlays[0].outcome, Outcome::SingleUp);

        let ny_comp = compute_overlays(&ny, Timeframe::M5, &bars, false, DEFAULT_IB_BARS);
        assert_eq!(ny_comp.overlays.len(), 1);
        assert_eq!(ny_comp.overlays[0].ib_start_idx, 13);
        assert!((ny_comp.overlays[0].ib_high - 3650.0).abs() < 1e-9);
        assert_eq!(ny_comp.overlays[0].outcome, Outcome::SingleDown);
    }

    #[::core::prelude::v1::test]
    fn break_markers_detect_all_four_outcomes() {
        let study = august_london_study();

        // SingleUp (2026-08-03 is BST -> London 07:00 UTC)
        let up_bars = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[
                (99.0, 91.0, 95.0),
                (102.0, 95.0, 101.0),
                (106.0, 99.0, 104.0),
            ],
        );
        let up_ov =
            &compute_overlays(&study, Timeframe::M5, &up_bars, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(up_ov.outcome, Outcome::SingleUp);
        assert_eq!(up_ov.first_break_up_idx, Some(IB_BARS + 1));
        assert_eq!(up_ov.first_break_down_idx, None);

        // SingleDown
        let dn_bars = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[(99.0, 90.0, 94.0), (98.0, 88.5, 89.2)],
        );
        let dn_ov =
            &compute_overlays(&study, Timeframe::M5, &dn_bars, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(dn_ov.outcome, Outcome::SingleDown);
        assert_eq!(dn_ov.first_break_up_idx, None);
        assert_eq!(dn_ov.first_break_down_idx, Some(IB_BARS + 1));

        // DoubleBreak
        let db_bars = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[(101.0, 92.0, 100.5), (99.0, 91.0, 95.0), (97.0, 87.0, 88.5)],
        );
        let db_ov =
            &compute_overlays(&study, Timeframe::M5, &db_bars, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(db_ov.outcome, Outcome::DoubleBreak);
        assert_eq!(db_ov.first_break_up_idx, Some(IB_BARS));
        assert_eq!(db_ov.first_break_down_idx, Some(IB_BARS + 2));

        // NoBreak
        let nb_bars = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[(100.0, 90.0, 95.0), (99.5, 90.5, 94.0)],
        );
        let nb_ov =
            &compute_overlays(&study, Timeframe::M5, &nb_bars, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(nb_ov.outcome, Outcome::NoBreak);
        assert_eq!(nb_ov.first_break_up_idx, None);
        assert_eq!(nb_ov.first_break_down_idx, None);
    }

    #[::core::prelude::v1::test]
    fn wick_only_pokes_do_not_trigger_close_based_breaks() {
        let study = august_london_study();

        // Upside wick above IB High (100.0), close at or below 100.0 -> NoBreak
        let wick_up = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[(103.5, 95.0, 99.8), (102.0, 96.0, 100.0)],
        );
        let up_ov =
            &compute_overlays(&study, Timeframe::M5, &wick_up, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(up_ov.outcome, Outcome::NoBreak);
        assert_eq!(up_ov.first_break_up_idx, None);
        assert_eq!(up_ov.first_break_down_idx, None);

        // Downside wick below IB Low (90.0), close at or above 90.0 -> NoBreak
        let wick_dn = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[(96.0, 86.5, 90.2), (95.0, 88.0, 90.0)],
        );
        let dn_ov =
            &compute_overlays(&study, Timeframe::M5, &wick_dn, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(dn_ov.outcome, Outcome::NoBreak);
        assert_eq!(dn_ov.first_break_up_idx, None);
        assert_eq!(dn_ov.first_break_down_idx, None);

        // Early wick-only pokes on both sides followed by a later close-confirmed
        // upside break and then downside break: markers land on exact close bars.
        let mixed = build_session_bars_with_closes(
            0,
            7,
            0,
            100.0,
            90.0,
            &[
                (104.0, 94.0, 99.5),  // bar IB+0: wick-only up (ignored)
                (96.0, 87.0, 90.5),   // bar IB+1: wick-only down (ignored)
                (102.0, 97.0, 100.8), // bar IB+2: close-confirmed up break
                (95.0, 88.0, 89.1),   // bar IB+3: close-confirmed down break
            ],
        );
        let mixed_ov =
            &compute_overlays(&study, Timeframe::M5, &mixed, false, DEFAULT_IB_BARS).overlays[0];
        assert_eq!(mixed_ov.outcome, Outcome::DoubleBreak);
        assert_eq!(mixed_ov.first_break_up_idx, Some(IB_BARS + 2));
        assert_eq!(mixed_ov.first_break_down_idx, Some(IB_BARS + 3));
    }

    #[::core::prelude::v1::test]
    fn handles_empty_short_exact12_non5m_and_illustrative_safely() {
        let london = august_london_study();
        let june = june_study();

        // Empty bars
        let empty = compute_overlays(&london, Timeframe::M5, &[], false, DEFAULT_IB_BARS);
        assert!(empty.overlays.is_empty());
        assert!(empty.status_chip.is_some());

        // Short (< 12 bars)
        let short_bars = build_session_bars(0, 7, 0, 100.0, 90.0, &[])[..7].to_vec();
        let short = compute_overlays(&london, Timeframe::M5, &short_bars, false, DEFAULT_IB_BARS);
        assert!(short.overlays.is_empty());
        assert!(short.status_chip.is_some());

        // Exact 12 bars (0 post-IB bars) must not overflow in measure_ib12
        let exact12 = build_session_bars(0, 7, 0, 100.0, 90.0, &[]);
        assert_eq!(exact12.len(), IB_BARS);
        let ex_comp = compute_overlays(&london, Timeframe::M5, &exact12, false, DEFAULT_IB_BARS);
        assert_eq!(ex_comp.overlays.len(), 1);
        assert_eq!(ex_comp.overlays[0].outcome, Outcome::NoBreak);

        // Higher timeframe study overlays are hidden.
        let full = build_session_bars(0, 7, 0, 100.0, 90.0, &[(105.0, 95.0)]);
        let h4 = compute_overlays(&london, Timeframe::H4, &full, false, DEFAULT_IB_BARS);
        assert!(h4.overlays.is_empty());
        assert_eq!(h4.status_chip.as_deref(), Some("IB12 overlays use 5m bars"));

        // June (Illustrative) always produces labeled illustrative overlay
        let june_comp = compute_overlays(&june, Timeframe::M5, &full, false, DEFAULT_IB_BARS);
        assert!(june_comp.is_illustrative);
        assert_eq!(
            june_comp.status_chip.as_deref(),
            Some("Illustrative fixture")
        );
        assert!(!june_comp.overlays.is_empty());
    }

    #[::core::prelude::v1::test]
    fn dst_aware_session_open_winter_and_summer() {
        let london = august_london_study();
        let ny = august_new_york_study();

        // Winter: 2026-12-22 (EST / GMT)
        let dec_day = days_from_civil(2026, 12, 22);
        assert_eq!(
            study_session_start_utc_minutes(&ny, dec_day),
            Some(14 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, dec_day),
            Some(8 * 60)
        );

        // Summer: 2026-07-15 (EDT / BST)
        let jul_day = days_from_civil(2026, 7, 15);
        assert_eq!(
            study_session_start_utc_minutes(&ny, jul_day),
            Some(13 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, jul_day),
            Some(7 * 60)
        );

        // Verify compute_overlays picks 14:30 UTC for New York in December 2026
        let dec_base = dec_day * 86_400;
        let mut dec_ny_bars = Vec::new();
        for i in 0..(IB_BARS + 2) {
            let ts = dec_base + (14 * 60 + 30) * 60 + (i as i64) * 300;
            let (h, c) = if i == IB_BARS + 1 {
                (235.0, 233.0)
            } else {
                (230.0, 229.0)
            };
            dec_ny_bars.push(make_bar(ts, 228.0, h, 225.0, c));
        }
        let dec_comp = compute_overlays(&ny, Timeframe::M5, &dec_ny_bars, false, DEFAULT_IB_BARS);
        assert_eq!(dec_comp.overlays.len(), 1);
        assert_eq!(dec_comp.overlays[0].ib_start_idx, 0);
        assert_eq!(dec_comp.overlays[0].ib_end_idx, IB_BARS);
        assert_eq!(dec_comp.overlays[0].outcome, Outcome::SingleUp);

        // Missing-session chip uses local ET label with resolved winter UTC time
        let wrong_bars = vec![make_bar(dec_base + 10 * 3_600, 228.0, 230.0, 225.0, 229.0); IB_BARS];
        let miss = compute_overlays(&ny, Timeframe::M5, &wrong_bars, false, DEFAULT_IB_BARS);
        assert!(miss.overlays.is_empty());
        assert_eq!(
            miss.status_chip.as_deref(),
            Some("No New York 09:30 ET (14:30 UTC) session in bars")
        );
    }

    #[::core::prelude::v1::test]
    fn dst_boundary_dates_2026() {
        let london = august_london_study();
        let ny = august_new_york_study();

        // US DST start: 2nd Sunday in March 2026 is Mar 8.
        // Mar 7 (EST) -> 14:30 UTC; Mar 8 & Mar 9 (EDT) -> 13:30 UTC.
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 3, 7)),
            Some(14 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 3, 8)),
            Some(13 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 3, 9)),
            Some(13 * 60 + 30)
        );

        // US DST end: 1st Sunday in November 2026 is Nov 1.
        // Oct 31 (EDT) -> 13:30 UTC; Nov 1 & Nov 2 (EST) -> 14:30 UTC.
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 10, 31)),
            Some(13 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 11, 1)),
            Some(14 * 60 + 30)
        );
        assert_eq!(
            study_session_start_utc_minutes(&ny, days_from_civil(2026, 11, 2)),
            Some(14 * 60 + 30)
        );

        // UK DST start: last Sunday in March 2026 is Mar 29.
        // Mar 28 (GMT) -> 08:00 UTC; Mar 29 & Mar 30 (BST) -> 07:00 UTC.
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 3, 28)),
            Some(8 * 60)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 3, 29)),
            Some(7 * 60)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 3, 30)),
            Some(7 * 60)
        );

        // UK DST end: last Sunday in October 2026 is Oct 25.
        // Oct 24 (BST) -> 07:00 UTC; Oct 25 & Oct 26 (GMT) -> 08:00 UTC.
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 10, 24)),
            Some(7 * 60)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 10, 25)),
            Some(8 * 60)
        );
        assert_eq!(
            study_session_start_utc_minutes(&london, days_from_civil(2026, 10, 26)),
            Some(8 * 60)
        );
    }

    #[::core::prelude::v1::test]
    fn configurable_ib_bars_and_clamping() {
        assert_eq!(clamp_ib_bars(0), MIN_IB_BARS);
        assert_eq!(clamp_ib_bars(1), 1);
        assert_eq!(clamp_ib_bars(12), 12);
        assert_eq!(clamp_ib_bars(25), 25);
        assert_eq!(clamp_ib_bars(26), MAX_IB_BARS);
        assert_eq!(clamp_ib_bars(999), MAX_IB_BARS);

        let ny = august_new_york_study();
        let dec_day = days_from_civil(2026, 12, 22);
        let start = dec_day * 86_400 + (14 * 60 + 30) * 60;

        // Build 26 bars (first bar 100..110, bar 1 closes above 110 at 112 -> >=0.5x ext,
        // bar 24 stays inside, bar 25 closes below 100 at 94).
        let mut bars = Vec::with_capacity(26);
        for i in 0..26 {
            let (h, l, c) = match i {
                0 => (110.0, 100.0, 105.0),
                1 => (116.0, 101.0, 112.0),
                25 => (108.0, 92.0, 94.0),
                _ => (109.0, 101.0, 105.0),
            };
            bars.push(make_bar(start + (i as i64) * 300, 105.0, h, l, c));
        }

        // ib_bars = 1 -> IB is bar 0 (100..110, width 10, half_ext 115/95), DoubleBreak
        let c1 = compute_overlays(&ny, Timeframe::M5, &bars, false, 1);
        assert_eq!(c1.overlays.len(), 1);
        assert_eq!(c1.overlays[0].ib_end_idx, 1);
        assert!((c1.overlays[0].ib_high - 110.0).abs() < 1e-9);
        assert!((c1.overlays[0].ib_low - 100.0).abs() < 1e-9);
        assert!((c1.overlays[0].half_ext_up - 115.0).abs() < 1e-9);
        assert!((c1.overlays[0].half_ext_down - 95.0).abs() < 1e-9);
        assert_eq!(c1.overlays[0].outcome, Outcome::DoubleBreak);
        assert!(c1.overlays[0].reached_half_ib_ext);
        assert_eq!(c1.overlays[0].first_break_up_idx, Some(1));
        assert_eq!(c1.overlays[0].first_break_down_idx, Some(25));
        assert!(
            format_header_badge(&ny, &c1, 1, |p| format!("{p:.2}")).starts_with("New York IB1 ")
        );

        // ib_bars = 12 -> matches measure_ib12
        let scale = 10f64.powi(ny.price_digits as i32);
        let pairs: Vec<(i64, i64)> = bars
            .iter()
            .map(|b| {
                (
                    (b.high * scale).round() as i64,
                    (b.low * scale).round() as i64,
                )
            })
            .collect();
        let m12 = measure_ib12(&pairs, ny.price_digits);
        let c12 = compute_overlays(&ny, Timeframe::M5, &bars, false, 12);
        assert_eq!(c12.overlays.len(), 1);
        assert_eq!(c12.overlays[0].ib_end_idx, 12);
        assert!((c12.overlays[0].ib_high - m12.ib_high).abs() < 1e-9);
        assert!((c12.overlays[0].ib_low - m12.ib_low).abs() < 1e-9);
        assert_eq!(c12.overlays[0].outcome, m12.outcome);
        assert_eq!(c12.overlays[0].reached_half_ib_ext, m12.reached_half_ib_ext);

        // ib_bars = 25 -> IB spans 0..25 (100..116), bar 25 breaks down to 92
        let c25 = compute_overlays(&ny, Timeframe::M5, &bars, false, 25);
        assert_eq!(c25.overlays.len(), 1);
        assert_eq!(c25.overlays[0].ib_end_idx, 25);
        assert!((c25.overlays[0].ib_high - 116.0).abs() < 1e-9);
        assert!((c25.overlays[0].ib_low - 100.0).abs() < 1e-9);
        assert_eq!(c25.overlays[0].outcome, Outcome::SingleDown);
        assert_eq!(c25.overlays[0].first_break_down_idx, Some(25));
        assert!(
            format_header_badge(&ny, &c25, 25, |p| format!("{p:.2}")).starts_with("New York IB25 ")
        );

        // Short session with ib_bars = 25 returns clear status chip without panicking
        let short25 = compute_overlays(&ny, Timeframe::M5, &bars[..20], false, 25);
        assert!(short25.overlays.is_empty());
        assert_eq!(
            short25.status_chip.as_deref(),
            Some("Need 25+ 5m bars for IB25")
        );
    }

    #[::core::prelude::v1::test]
    fn stretch_trigger_levels_preserve_plain_ib_and_expand_symmetrically() {
        assert_eq!(stretch_trigger_levels(110.0, 100.0, 0.0), (110.0, 100.0));
        assert_eq!(stretch_trigger_levels(110.0, 100.0, 2.5), (112.5, 97.5));
    }

    #[::core::prelude::v1::test]
    fn breakout_day_computation_uses_causal_base_and_offset() {
        let days = vec![
            DailyOhlc {
                day_key: 10,
                open: 100.0,
                high: 110.0,
                low: 90.0,
                close: 105.0,
            },
            DailyOhlc {
                day_key: 11,
                open: 108.0,
                high: 120.0,
                low: 100.0,
                close: 115.0,
            },
        ];
        let result = compute_breakout_days(
            &days,
            ReferenceAnchor::PriorClose,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
        );
        assert_eq!(result[0].base, None);
        assert_eq!(result[0].offset, None);
        assert_eq!(result[1].base, Some(105.0));
        assert_eq!(result[1].offset, Some(10.0));
        assert_eq!(
            result[1].base.map(|base| base + result[1].offset.unwrap()),
            Some(115.0)
        );
    }

    #[::core::prelude::v1::test]
    fn today_open_segments_follow_selected_pair_bounds() {
        use bajang_core::indicators::OhlcvBar;
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        let date = days_from_civil(2026, 7, 10);
        let (open, close) = session_pair_bounds_utc(SessionPair::UkRth, date);
        let bar = |timestamp, price| OhlcvBar {
            timestamp,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 1.0,
        };
        let bars = vec![
            bar(open - 300, 10.0),
            bar(open, 111.0),
            bar(open + 300, 112.0),
            bar(close - 300, 113.0),
            bar(close, 999.0),
        ];
        let days = bajang_core::stretch::aggregate_ny_days(&bars);
        let segments = compute_breakout_segments(
            &bars,
            &days,
            ReferenceAnchor::TodayOpen,
            StretchSpec::None,
            SessionPair::UkRth,
        );
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].base, 111.0);
        assert_eq!((segments[0].start_ts, segments[0].end_ts), (open, close));
    }

    #[::core::prelude::v1::test]
    fn prior_close_reads_previous_selected_pair_closing_bar() {
        use bajang_core::indicators::OhlcvBar;
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        let prior_date = days_from_civil(2026, 7, 9);
        let date = days_from_civil(2026, 7, 10);
        let (prior_open, prior_close) = session_pair_bounds_utc(SessionPair::UkRth, prior_date);
        let (open, close) = session_pair_bounds_utc(SessionPair::UkRth, date);
        let bar = |timestamp, open, close| OhlcvBar {
            timestamp,
            open,
            high: open,
            low: open,
            close,
            volume: 1.0,
        };
        let bars = vec![
            bar(prior_open, 100.0, 100.0),
            bar(prior_close - 300, 101.0, 107.0),
            bar(prior_close, 999.0, 999.0),
            bar(open, 120.0, 120.0),
            bar(close, 888.0, 888.0),
        ];
        let days = bajang_core::stretch::aggregate_ny_days(&bars);
        let segments = compute_breakout_segments(
            &bars,
            &days,
            ReferenceAnchor::PriorClose,
            StretchSpec::None,
            SessionPair::UkRth,
        );
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].base, 107.0);
        assert_eq!((segments[0].start_ts, segments[0].end_ts), (open, close));
    }

    #[::core::prelude::v1::test]
    fn prior_ohlc_anchors_use_completed_selected_pair_values() {
        use bajang_core::indicators::OhlcvBar;
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        let prior_date = days_from_civil(2026, 7, 9);
        let date = days_from_civil(2026, 7, 10);
        let (prior_open, prior_close) = session_pair_bounds_utc(SessionPair::UkRth, prior_date);
        let (open, close) = session_pair_bounds_utc(SessionPair::UkRth, date);
        let bar = |timestamp, o, h, l, c| OhlcvBar {
            timestamp,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: 1.0,
        };
        let bars = vec![
            bar(prior_open, 100.0, 120.0, 90.0, 110.0),
            bar(prior_close - 300, 110.0, 130.0, 85.0, 105.0),
            bar(open, 140.0, 145.0, 135.0, 142.0),
            bar(close - 300, 142.0, 150.0, 138.0, 148.0),
        ];
        let days = bajang_core::stretch::aggregate_ny_days(&bars);
        let base_for = |anchor| {
            compute_breakout_segments(&bars, &days, anchor, StretchSpec::None, SessionPair::UkRth)
                .last()
                .unwrap()
                .base
        };
        assert_eq!(base_for(ReferenceAnchor::PriorClose), 105.0);
        assert_eq!(base_for(ReferenceAnchor::PriorHigh), 130.0);
        assert_eq!(base_for(ReferenceAnchor::PriorLow), 85.0);
        assert_eq!(base_for(ReferenceAnchor::PriorHl2), 107.5);
    }

    #[::core::prelude::v1::test]
    fn gold_box_bounds_resolve_each_timestamp_on_us_dst_transition_sundays() {
        // 2026-03-08: US spring forward at 07:00 UTC (EST UTC-5 -> EDT UTC-4; NY+7: UTC+2 -> UTC+3).
        // 03:05 and 06:05 NY+7 occur before 07:00 UTC (use UTC+2), 18:55 NY+7 occurs after (use UTC+3).
        let spring_forward_day = nth_sunday_day(2026, 3, 2);
        let (sf_start, sf_end, sf_exit) = gold_box_bounds_utc(spring_forward_day);
        assert_eq!(sf_start.rem_euclid(86_400), (60 + 5) * 60); // 01:05 UTC
        assert_eq!(sf_end.rem_euclid(86_400), (4 * 60 + 5) * 60); // 04:05 UTC
        assert_eq!(sf_exit.rem_euclid(86_400), (15 * 60 + 55) * 60); // 15:55 UTC

        // 2026-11-01: US fall back at 06:00 UTC (EDT UTC-4 -> EST UTC-5; NY+7: UTC+3 -> UTC+2).
        // 03:05 and 06:05 NY+7 occur before 06:00 UTC (use UTC+3), 18:55 NY+7 occurs after (use UTC+2).
        let fall_back_day = nth_sunday_day(2026, 11, 1);
        let (fb_start, fb_end, fb_exit) = gold_box_bounds_utc(fall_back_day);
        assert_eq!(fb_start.rem_euclid(86_400), 5 * 60); // 00:05 UTC
        assert_eq!(fb_end.rem_euclid(86_400), (3 * 60 + 5) * 60); // 03:05 UTC
        assert_eq!(fb_exit.rem_euclid(86_400), (16 * 60 + 55) * 60); // 16:55 UTC
    }

    #[::core::prelude::v1::test]
    fn gold_box_viewport_culling_returns_only_intersecting_windows() {
        let mk = |utc_day: i64, start_idx: usize, end_idx: usize, exit_idx: Option<usize>| {
            GoldBoxWindow {
                utc_day,
                start_idx,
                end_idx,
                exit_idx,
                high: 2010.0,
                low: 2000.0,
                stop_ref_pct: GOLD_BOX_STOP_PCT,
            }
        };
        let boxes = vec![
            mk(1, 10, 45, Some(180)), // wholly before vis_start=200
            mk(2, 200, 235, None),    // no exit_idx; body ends at 235 (included when vis_start <= 235)
            mk(3, 250, 285, Some(420)), // body before vis_start=400, exit inside [400, 600)
            mk(4, 430, 465, Some(590)), // wholly inside [400, 600)
            mk(5, 595, 630, Some(750)), // starts inside [400, 600), extends past vis_end
            mk(6, 600, 635, Some(780)), // starts at vis_end (excluded)
            mk(7, 900, 935, Some(1080)), // wholly after vis_end
        ];

        let vis = visible_gold_box_windows(&boxes, 400, 600);
        let days: Vec<i64> = vis.iter().map(|b| b.utc_day).collect();
        assert_eq!(days, vec![3, 4, 5]);

        let vis_early = visible_gold_box_windows(&boxes, 220, 240);
        let early_days: Vec<i64> = vis_early.iter().map(|b| b.utc_day).collect();
        assert_eq!(early_days, vec![2]);

        assert!(visible_gold_box_windows(&boxes, 600, 600).is_empty());
        assert!(visible_gold_box_windows(&boxes, 800, 850).is_empty());
        assert!(visible_gold_box_windows(&[], 0, 100).is_empty());
    }

    #[::core::prelude::v1::test]
    fn gold_box_quadrants_computes_exact_25_50_75_and_handles_degenerate() {
        let bx = GoldBoxWindow {
            utc_day: 20_468,
            start_idx: 13,
            end_idx: 48,
            exit_idx: Some(203),
            high: 2605.0,
            low: 2595.0,
            stop_ref_pct: GOLD_BOX_STOP_PCT,
        };
        let quads = gold_box_quadrants(&bx).expect("valid range should yield quadrants");
        assert_eq!(quads[0], (2597.5, "25%"));
        assert_eq!(quads[1], (2600.0, "50%"));
        assert_eq!(quads[2], (2602.5, "75%"));

        // Zero-range, inverted, and non-finite boxes return None without crashing.
        assert_eq!(gold_box_quadrants(&GoldBoxWindow { high: 2600.0, low: 2600.0, ..bx }), None);
        assert_eq!(gold_box_quadrants(&GoldBoxWindow { high: 2590.0, low: 2600.0, ..bx }), None);
        assert_eq!(gold_box_quadrants(&GoldBoxWindow { high: f64::NAN, ..bx }), None);
        assert_eq!(gold_box_quadrants(&GoldBoxWindow { low: f64::NEG_INFINITY, ..bx }), None);
    }

    #[::core::prelude::v1::test]
    fn gold_box_quadrants_reuse_ray_span_when_box_scrolls_off_left() {
        let bx = GoldBoxWindow {
            utc_day: 20_468,
            start_idx: 13,
            end_idx: 48,
            exit_idx: Some(203),
            high: 2620.0,
            low: 2600.0,
            stop_ref_pct: GOLD_BOX_STOP_PCT,
        };
        let boxes = [bx];
        let origin_x = 100.0;
        let width = 1000.0;
        let vis_start = 60; // past box end_idx (48), before exit_idx (203)
        let vis_len = 160;
        let slot_w = width / vis_len as f32;

        let vis = visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let geom = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(geom.box_span, None);
        assert_eq!(
            geom.ray_span,
            Some((origin_x, origin_x + (203 - 60 + 1) as f32 * slot_w))
        );
        let quads = gold_box_quadrants(&vis[0]).expect("quadrants available off-left");
        assert_eq!(quads, [(2605.0, "25%"), (2610.0, "50%"), (2615.0, "75%")]);
    }

    #[::core::prelude::v1::test]
    fn gold_box_extensions_match_ib_math_and_handle_degenerate() {
        let bx = GoldBoxWindow {
            utc_day: 20_468,
            start_idx: 13,
            end_idx: 48,
            exit_idx: Some(203),
            high: 2610.0,
            low: 2600.0,
            stop_ref_pct: GOLD_BOX_STOP_PCT,
        };
        let all_on = OverlayLevels {
            ext_05: true,
            ext_10: true,
            ext_15: true,
            ext_20: true,
            ..OverlayLevels::default()
        };
        let got: Vec<(f64, &'static str)> = gold_box_extensions(&bx, all_on)
            .into_iter()
            .flatten()
            .collect();
        let ib = IbOverlay {
            date: String::new(),
            study_label: "IB",
            is_fixture: false,
            ib_start_idx: 0,
            ib_end_idx: 0,
            session_end_idx: 0,
            session_end_ts: 0,
            ib_high: bx.high,
            ib_low: bx.low,
            half_ext_up: bx.high + 0.5 * (bx.high - bx.low),
            half_ext_down: bx.low - 0.5 * (bx.high - bx.low),
            outcome: Outcome::NoBreak,
            reached_half_ib_ext: false,
            first_break_up_idx: None,
            first_break_down_idx: None,
        };
        let expected: Vec<(f64, &'static str)> = selected_overlay_entries(&ib, all_on)
            .into_iter()
            .map(|e| (e.price, e.label))
            .collect();
        assert_eq!(got, expected);
        assert_eq!(
            got,
            vec![
                (2615.0, "+0.5R"),
                (2595.0, "-0.5R"),
                (2620.0, "+1.0R"),
                (2590.0, "-1.0R"),
                (2625.0, "+1.5R"),
                (2585.0, "-1.5R"),
                (2630.0, "+2.0R"),
                (2580.0, "-2.0R"),
            ]
        );

        // Zero-range, inverted, and non-finite boxes return no extensions without panicking.
        for bad in [
            GoldBoxWindow { high: 2600.0, low: 2600.0, ..bx },
            GoldBoxWindow { high: 2590.0, low: 2600.0, ..bx },
            GoldBoxWindow { high: f64::NAN, ..bx },
            GoldBoxWindow { low: f64::NEG_INFINITY, ..bx },
        ] {
            assert!(gold_box_extensions(&bad, all_on).into_iter().all(|e| e.is_none()));
        }

        // Disabled toggles produce no entries.
        assert!(gold_box_extensions(&bx, OverlayLevels::default())
            .into_iter()
            .all(|e| e.is_none()));
    }

    #[::core::prelude::v1::test]
    fn gold_box_extensions_reuse_ray_span_off_left_including_trailing_day() {
        let bx = GoldBoxWindow {
            utc_day: 20_468,
            start_idx: 13,
            end_idx: 48,
            exit_idx: None, // trailing in-progress day
            high: 2620.0,
            low: 2600.0,
            stop_ref_pct: GOLD_BOX_STOP_PCT,
        };
        let boxes = [bx];
        let origin_x = 100.0;
        let width = 1000.0;
        let vis_start = 60;
        let vis_len = 160;

        let vis = visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let geom = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(geom.box_span, None);
        assert_eq!(geom.ray_span, Some((origin_x, origin_x + width)));
        assert_eq!(geom.exit_x, None);

        let levels = OverlayLevels {
            ext_10: true,
            ext_20: true,
            ..OverlayLevels::default()
        };
        let exts: Vec<(f64, &'static str)> = gold_box_extensions(&vis[0], levels)
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(
            exts,
            vec![
                (2640.0, "+1.0R"),
                (2580.0, "-1.0R"),
                (2660.0, "+2.0R"),
                (2560.0, "-2.0R"),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn gold_box_pan_clipping_keeps_remainder_and_rays_visible() {
        // Simulate a winter day (2026-12-31, EST -> NY+7 = UTC+2) of 5m bars:
        // 03:05 NY+7 = 01:05 UTC (idx 13), last box bar 04:00 UTC (idx 48),
        // 06:05 NY+7 = 04:05 UTC (idx 49), exit 18:55 NY+7 = 16:55 UTC (idx 203).
        let day = days_from_civil(2026, 12, 31);
        let day_start = day * 86_400;
        let bars: Vec<Bar> = (0..288usize)
            .map(|i| {
                let ts = day_start + (i as i64) * 300;
                make_bar(ts, 2600.0, 2605.0, 2595.0, 2602.0)
            })
            .collect();
        let boxes = compute_gold_box_windows(&bars);
        assert_eq!(boxes.len(), 1);
        let bx = boxes[0];
        assert_eq!(bx.start_idx, 13);
        assert_eq!(bx.end_idx, 48);
        assert_eq!(bx.exit_idx, Some(203));

        let origin_x = 100.0;
        let width = 1000.0;

        // Case 1: Box partially scrolled off the left edge (vis_start strictly inside box).
        let vis_start = 30;
        let vis_len = 200; // vis_end = 230 (past exit_idx 203)
        let slot_w = width / vis_len as f32;
        let vis = visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let g = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(
            g.box_span,
            Some((origin_x, origin_x + (48 - 30 + 1) as f32 * slot_w))
        );
        assert_eq!(
            g.ray_span,
            Some((
                origin_x + (48 - 30 + 1) as f32 * slot_w,
                origin_x + (203 - 30 + 1) as f32 * slot_w,
            ))
        );
        assert_eq!(
            g.exit_x,
            Some(origin_x + (203 - 30) as f32 * slot_w + slot_w * 0.5)
        );

        // Case 2: Exact pan report — left edge at 12/31 04:05 UTC (idx 49, right after bx.end_idx),
        // viewport spans 04:05 UTC..16:05 UTC (vis_len = 144, vis_end = 193 < exit_idx 203).
        let vis_start = 49;
        let vis_len = 144;
        let vis = visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let g = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(g.box_span, None);
        assert_eq!(g.ray_span, Some((origin_x, origin_x + width)));
        assert_eq!(g.exit_x, None);

        // Case 3: Box body off left edge, exit marker visible inside viewport.
        let vis_start = 49;
        let vis_len = 180; // vis_end = 229 > exit_idx 203
        let slot_w = width / vis_len as f32;
        let vis = visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let g = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(g.box_span, None);
        assert_eq!(
            g.ray_span,
            Some((origin_x, origin_x + (203 - 49 + 1) as f32 * slot_w))
        );
        assert_eq!(
            g.exit_x,
            Some(origin_x + (203 - 49) as f32 * slot_w + slot_w * 0.5)
        );

        // Case 4: Exit marker also scrolled off left edge.
        let vis_start = 204;
        let vis_len = 80;
        assert!(visible_gold_box_windows(&boxes, vis_start, vis_start + vis_len).is_empty());

        // Case 5: In-progress day (exit_idx == None) after box body scrolled off left edge.
        let in_progress = vec![GoldBoxWindow {
            exit_idx: None,
            ..bx
        }];
        let vis_start = 49;
        let vis_len = 144;
        let vis = visible_gold_box_windows(&in_progress, vis_start, vis_start + vis_len);
        assert_eq!(vis.len(), 1);
        let g = gold_box_draw_geometry(&vis[0], vis_start, vis_len, origin_x, width);
        assert_eq!(g.box_span, None);
        assert_eq!(g.ray_span, Some((origin_x, origin_x + width)));
        assert_eq!(g.exit_x, None);
    }

    #[::core::prelude::v1::test]
    fn compute_gold_box_windows_single_pass_handles_100k_bars_fast() {
        let start_day = days_from_civil(2026, 1, 1);
        let start_ts = start_day * 86_400;
        let bar_count = 100_000usize;
        let bars: Vec<Bar> = (0..bar_count)
            .map(|i| {
                let ts = start_ts + (i as i64) * 300;
                let base = 2000.0 + (i % 100) as f64 * 0.25;
                make_bar(ts, base, base + 2.0, base - 1.5, base + 0.5)
            })
            .collect();

        let t0 = std::time::Instant::now();
        let boxes = compute_gold_box_windows(&bars);
        let elapsed = t0.elapsed();

        // 100,000 / 288 = 347 full days + 64 bars (5h20m, covers 01:05–04:05 UTC on day 348).
        assert_eq!(boxes.len(), bar_count.div_ceil(288));
        eprintln!(
            "compute_gold_box_windows({bar_count} bars -> {} windows): {elapsed:?}",
            boxes.len()
        );
        assert!(
            elapsed.as_millis() < 250,
            "compute_gold_box_windows on {bar_count} bars took {elapsed:?}"
        );
        // Verify first day (winter, EST -> NY+7 = UTC+2): 03:05 NY+7 = 01:05 UTC, 06:05 NY+7 = 04:05 UTC.
        let first = &boxes[0];
        assert_eq!(bars[first.start_idx].timestamp.rem_euclid(86_400), 65 * 60);
        assert_eq!(bars[first.end_idx].timestamp.rem_euclid(86_400), 4 * 3_600);
        assert_eq!(
            bars[first.exit_idx.expect("exit idx")]
                .timestamp
                .rem_euclid(86_400),
            (16 * 60 + 55) * 60
        );
    }
}
