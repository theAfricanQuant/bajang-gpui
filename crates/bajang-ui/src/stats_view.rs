//! Fortress powered initial balance statistics view.
use crate::theme::*;
use bajang_core::extra_stats::{
    compute_gap_fill_stats, compute_opening_candle_stats, GapFillStatsReport,
    OpeningCandleStatsReport,
};
use bajang_core::ib_stats::{
    compute_ib_by_color, compute_ib_decision_stats, compute_ib_stats,
    compute_ib_stats_with_stretch, IbColorBreakdown, IbOutcome, IbSession, IbStatsReport, Weekday,
};
use bajang_core::indicators::OhlcvBar;
use bajang_core::power_hour::{compute_power_hour, PowerHourOutcome, PowerHourSummary};
use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
use bajang_core::stretch::{
    compute_stretch_series, evaluate_breakout_filters, BreakoutFilter, DailyOhlc, ReferenceAnchor,
    StretchSpec,
};
use bajang_data::fortress::{load_fortress_bars, StatsWindow, FORTRESS_ASSETS};
use gpui::prelude::*;
use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const MAX_STATS_REPORT_CACHE_ENTRIES: usize = 64;

fn insert_bounded_report<T>(
    cache: &RefCell<HashMap<String, Rc<T>>>,
    key: String,
    report: T,
) -> Rc<T> {
    let report = Rc::new(report);
    let mut entries = cache.borrow_mut();
    if entries.len() >= MAX_STATS_REPORT_CACHE_ENTRIES {
        entries.clear();
    }
    entries.insert(key, Rc::clone(&report));
    report
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    asset_idx: usize,
    window: StatsWindowKey,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StatsWindowKey {
    SixMonths,
    OneYear,
    ThreeYears,
    All,
}
impl From<StatsWindow> for StatsWindowKey {
    fn from(w: StatsWindow) -> Self {
        match w {
            StatsWindow::SixMonths => Self::SixMonths,
            StatsWindow::OneYear => Self::OneYear,
            StatsWindow::ThreeYears => Self::ThreeYears,
            StatsWindow::All => Self::All,
        }
    }
}

pub struct StatsState {
    pub study: StatsStudy,
    pub asset_idx: usize,
    pub window: StatsWindow,
    pub weekday: Option<Weekday>,
    pub session: IbSession,
    pub day_by_day_open: bool,
    cache: HashMap<CacheKey, Result<Vec<OhlcvBar>, String>>,
    volatility_breakout_cache: RefCell<HashMap<String, Rc<VolatilityBreakoutStatsReport>>>,
    ib_report_cache: RefCell<HashMap<String, Rc<IbStatsReport>>>,
    gap_fill_cache: RefCell<HashMap<String, Rc<GapFillStatsReport>>>,
    opening_candle_cache: RefCell<HashMap<String, Rc<OpeningCandleStatsReport>>>,
    power_hour_cache: RefCell<HashMap<String, Rc<PowerHourStatsReport>>>,
    data_revision: u64,
    pub error: Option<String>,
    pub source_label: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsStudy {
    #[default]
    Ib,
    GapFill,
    OpeningCandle,
    PowerHour,
    VolatilityBreakout,
}

#[derive(Debug, Clone)]
pub struct PowerHourStatsReport {
    pub summary: PowerHourSummary,
    pub weekday: Option<Weekday>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakoutOutcome {
    UpOnly,
    DownOnly,
    DoubleBreak,
    NoBreak,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BreakoutTradeDay {
    pub date: i64,
    pub year: i64,
    pub outcome: BreakoutOutcome,
    pub return_points: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BreakoutYearSummary {
    pub year: i64,
    pub sessions: usize,
    pub triggered: usize,
    pub up_only: usize,
    pub down_only: usize,
    pub double_break: usize,
    pub no_break: usize,
    pub total_return: f64,
    pub trades: usize,
    pub wins: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VolatilityBreakoutStatsReport {
    pub days: Vec<BreakoutTradeDay>,
    pub total_sessions: usize,
    pub triggered: usize,
    pub up_only: usize,
    pub down_only: usize,
    pub double_break: usize,
    pub no_break: usize,
    pub total_return: f64,
    pub mean_trade: f64,
    pub trades: usize,
    pub wins: usize,
    pub win_rate: f64,
    pub top10_share: Option<f64>,
    pub years: Vec<BreakoutYearSummary>,
}

fn year_from_day(day: i64) -> i64 {
    let z = day + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y + 1
    } else {
        y
    }
}

/// Evaluates complete selected-pair sessions. Breakout returns are directional
/// from the first observed threshold touch to the pair close; double-break
/// classification still records both sides even when one side triggered first.
pub fn compute_volatility_breakout_report(
    bars: &[OhlcvBar],
    pair: SessionPair,
    anchor: ReferenceAnchor,
    stretch: StretchSpec,
    filter: BreakoutFilter,
) -> VolatilityBreakoutStatsReport {
    #[derive(Clone, Copy)]
    struct PairBar {
        ts: i64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
    }
    let mut sorted: Vec<_> = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect();
    sorted.sort_by_key(|b| b.timestamp);
    if sorted.is_empty() {
        return VolatilityBreakoutStatsReport::default();
    }
    let daily: Vec<DailyOhlc> = bajang_core::stretch::aggregate_ny_days(&sorted);
    let offsets = compute_stretch_series(&daily, stretch);
    let eligible = evaluate_breakout_filters(&daily, filter);
    let mut dates: Vec<i64> = sorted
        .iter()
        .map(|b| b.timestamp.div_euclid(86_400))
        .collect();
    dates.sort_unstable();
    dates.dedup();
    let mut result = VolatilityBreakoutStatsReport::default();
    let mut previous: Option<(f64, f64, f64, f64)> = None;
    for date in dates {
        let (start, end) = session_pair_bounds_utc(pair, date);
        // `sorted` is chronological, so locate this window with two binary
        // searches instead of filtering the entire history once per date.
        let session_start = sorted.partition_point(|b| b.timestamp < start);
        let session_end = sorted.partition_point(|b| b.timestamp < end);
        let session: Vec<PairBar> = sorted[session_start..session_end]
            .iter()
            .map(|b| PairBar {
                ts: b.timestamp,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
            })
            .collect();
        if session.is_empty() || session.last().unwrap().ts + 900 < end {
            continue;
        }
        let open = session[0].open;
        let close = session.last().unwrap().close;
        let high = session
            .iter()
            .map(|b| b.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let low = session.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
        let base = match anchor {
            ReferenceAnchor::TodayOpen => Some(open),
            ReferenceAnchor::PriorClose => previous.map(|p| p.3),
            ReferenceAnchor::PriorHigh => previous.map(|p| p.1),
            ReferenceAnchor::PriorLow => previous.map(|p| p.2),
            ReferenceAnchor::PriorHl2 => previous.map(|p| (p.1 + p.2) / 2.0),
            ReferenceAnchor::PriorHlc3 => previous.map(|p| (p.1 + p.2 + p.3) / 3.0),
            ReferenceAnchor::PriorOhlc4 => previous.map(|p| (p.0 + p.1 + p.2 + p.3) / 4.0),
            ReferenceAnchor::PriorHlcc4 => previous.map(|p| (p.1 + p.2 + 2.0 * p.3) / 4.0),
        };
        let daily_idx = daily.partition_point(|d| d.day_key <= date).checked_sub(1);
        let allowed = daily_idx.is_some_and(|i| eligible[i]);
        let offset = daily_idx.and_then(|i| offsets[i]);
        let (Some(base), Some(offset)) = (base, offset) else {
            previous = Some((open, high, low, close));
            continue;
        };
        if !allowed {
            previous = Some((open, high, low, close));
            continue;
        }
        let upper = base + offset;
        let lower = base - offset;
        let broke_up = high >= upper;
        let broke_down = low <= lower;
        let outcome = match (broke_up, broke_down) {
            (true, true) => BreakoutOutcome::DoubleBreak,
            (true, false) => BreakoutOutcome::UpOnly,
            (false, true) => BreakoutOutcome::DownOnly,
            (false, false) => BreakoutOutcome::NoBreak,
        };
        let first = session.iter().find_map(|b| {
            let up = b.high >= upper;
            let down = b.low <= lower;
            if up || down {
                Some(if up && down {
                    if (b.open - upper).abs() <= (b.open - lower).abs() {
                        (true, upper)
                    } else {
                        (false, lower)
                    }
                } else if up {
                    (true, upper)
                } else {
                    (false, lower)
                })
            } else {
                None
            }
        });
        let return_points =
            first.map(|(up, trigger)| if up { close - trigger } else { trigger - close });
        let day = BreakoutTradeDay {
            date,
            year: year_from_day(date),
            outcome,
            return_points,
        };
        result.total_sessions += 1;
        match outcome {
            BreakoutOutcome::UpOnly => {
                result.up_only += 1;
                result.triggered += 1
            }
            BreakoutOutcome::DownOnly => {
                result.down_only += 1;
                result.triggered += 1
            }
            BreakoutOutcome::DoubleBreak => {
                result.double_break += 1;
                result.triggered += 1
            }
            BreakoutOutcome::NoBreak => result.no_break += 1,
        }
        if let Some(ret) = return_points {
            result.total_return += ret;
            result.trades += 1;
            if ret > 0.0 {
                result.wins += 1;
            }
        }
        result.days.push(day);
        previous = Some((open, high, low, close));
    }
    aggregate_volatility_breakout_days(result.days)
}

pub fn aggregate_volatility_breakout_days(
    days: Vec<BreakoutTradeDay>,
) -> VolatilityBreakoutStatsReport {
    let mut result = VolatilityBreakoutStatsReport {
        days,
        ..Default::default()
    };
    let mut years: HashMap<i64, BreakoutYearSummary> = HashMap::new();
    for d in &result.days {
        result.total_sessions += 1;
        match d.outcome {
            BreakoutOutcome::UpOnly => {
                result.up_only += 1;
                result.triggered += 1
            }
            BreakoutOutcome::DownOnly => {
                result.down_only += 1;
                result.triggered += 1
            }
            BreakoutOutcome::DoubleBreak => {
                result.double_break += 1;
                result.triggered += 1
            }
            BreakoutOutcome::NoBreak => result.no_break += 1,
        }
        if let Some(r) = d.return_points {
            result.total_return += r;
            result.trades += 1;
            if r > 0.0 {
                result.wins += 1;
            }
        }
        let y = years.entry(d.year).or_insert(BreakoutYearSummary {
            year: d.year,
            ..Default::default()
        });
        y.sessions += 1;
        match d.outcome {
            BreakoutOutcome::UpOnly => {
                y.up_only += 1;
                y.triggered += 1
            }
            BreakoutOutcome::DownOnly => {
                y.down_only += 1;
                y.triggered += 1
            }
            BreakoutOutcome::DoubleBreak => {
                y.double_break += 1;
                y.triggered += 1
            }
            BreakoutOutcome::NoBreak => y.no_break += 1,
        }
        if let Some(r) = d.return_points {
            y.total_return += r;
            y.trades += 1;
            if r > 0.0 {
                y.wins += 1;
            }
        }
    }
    result.mean_trade = if result.trades == 0 {
        0.0
    } else {
        result.total_return / result.trades as f64
    };
    result.win_rate = if result.trades == 0 {
        0.0
    } else {
        result.wins as f64 * 100.0 / result.trades as f64
    };
    let mut returns: Vec<f64> = result.days.iter().filter_map(|d| d.return_points).collect();
    returns.sort_by(|a, b| b.total_cmp(a));
    if result.total_return > 0.0 {
        result.top10_share =
            Some(returns.into_iter().take(10).sum::<f64>() / result.total_return * 100.0);
    }
    result.years = years.into_values().collect();
    result.years.sort_by_key(|y| y.year);
    result
}

pub fn compute_power_hour_report(
    bars: &[OhlcvBar],
    weekday: Option<Weekday>,
) -> PowerHourStatsReport {
    let (mut days, _) = compute_power_hour(bars);
    if let Some(weekday) = weekday {
        days.retain(|day| {
            let weekday_index = (day.date_key + 4).rem_euclid(7);
            matches!(
                (weekday, weekday_index),
                (Weekday::Mon, 1)
                    | (Weekday::Tue, 2)
                    | (Weekday::Wed, 3)
                    | (Weekday::Thu, 4)
                    | (Weekday::Fri, 5)
            )
        });
    }
    let mut summary = PowerHourSummary {
        total_days: 0,
        broke_high: 0,
        broke_low: 0,
        broke_both: 0,
        no_break: 0,
    };
    for day in &days {
        summary.total_days += 1;
        match day.outcome {
            PowerHourOutcome::NoBreak => summary.no_break += 1,
            PowerHourOutcome::BrokeHigh => summary.broke_high += 1,
            PowerHourOutcome::BrokeLow => summary.broke_low += 1,
            PowerHourOutcome::BrokeBoth => summary.broke_both += 1,
        }
    }
    PowerHourStatsReport { summary, weekday }
}
impl Default for StatsState {
    fn default() -> Self {
        Self {
            study: StatsStudy::Ib,
            asset_idx: 0,
            window: StatsWindow::OneYear,
            weekday: None,
            session: IbSession::NewYork,
            day_by_day_open: false,
            cache: HashMap::new(),
            volatility_breakout_cache: RefCell::new(HashMap::new()),
            ib_report_cache: RefCell::new(HashMap::new()),
            gap_fill_cache: RefCell::new(HashMap::new()),
            opening_candle_cache: RefCell::new(HashMap::new()),
            power_hour_cache: RefCell::new(HashMap::new()),
            data_revision: 0,
            error: None,
            source_label: "Fortress M5 · XAUUSD · loading…".into(),
        }
    }
}
impl StatsState {
    pub fn cached_bars(&self, asset_idx: usize, window: StatsWindow) -> Option<&[OhlcvBar]> {
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache
            .get(&key)
            .and_then(|r| r.as_ref().ok())
            .map(Vec::as_slice)
    }

    pub fn has_cached_result(&self, asset_idx: usize, window: StatsWindow) -> bool {
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache.contains_key(&key)
    }

    pub fn cache_result(
        &mut self,
        asset_idx: usize,
        window: StatsWindow,
        result: Result<Vec<OhlcvBar>, String>,
    ) {
        if asset_idx.min(FORTRESS_ASSETS.len() - 1) == self.asset_idx.min(FORTRESS_ASSETS.len() - 1)
            && window == self.window
        {
            self.error = result
                .as_ref()
                .err()
                .map(|e| format!("Fortress data unavailable: {e}"));
            self.source_label = format!("Fortress M5 · {}", FORTRESS_ASSETS[self.asset_idx].symbol);
        }
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache.insert(key, result);
        self.data_revision = self.data_revision.wrapping_add(1);
        self.volatility_breakout_cache.borrow_mut().clear();
        self.ib_report_cache.borrow_mut().clear();
        self.gap_fill_cache.borrow_mut().clear();
        self.opening_candle_cache.borrow_mut().clear();
        self.power_hour_cache.borrow_mut().clear();
    }

    pub fn volatility_breakout_report(
        &self,
        bars: &[OhlcvBar],
        pair: SessionPair,
        anchor: ReferenceAnchor,
        stretch: StretchSpec,
        filter: BreakoutFilter,
    ) -> Rc<VolatilityBreakoutStatsReport> {
        let key = format!(
            "{}:{}:{:?}:{}:{pair:?}:{anchor:?}:{stretch:?}:{filter:?}",
            self.data_revision,
            self.asset_idx,
            self.window,
            bars.len()
        );
        if let Some(report) = self.volatility_breakout_cache.borrow().get(&key) {
            return Rc::clone(report);
        }
        insert_bounded_report(
            &self.volatility_breakout_cache,
            key,
            compute_volatility_breakout_report(bars, pair, anchor, stretch, filter),
        )
    }

    pub fn ib_report(
        &self,
        bars: &[OhlcvBar],
        session: IbSession,
        ib_bars: usize,
        weekday: Option<Weekday>,
        stretch: StretchSpec,
    ) -> Rc<IbStatsReport> {
        let key = format!(
            "{}:{}:{:?}:{}:{session:?}:{ib_bars}:{weekday:?}:{stretch:?}",
            self.data_revision,
            self.asset_idx,
            self.window,
            bars.len()
        );
        if let Some(report) = self.ib_report_cache.borrow().get(&key) {
            return Rc::clone(report);
        }
        let report = if stretch == StretchSpec::None {
            compute_ib_stats(bars, session, ib_bars, weekday)
        } else {
            let days = bajang_core::stretch::aggregate_ny_days(bars);
            let values = compute_stretch_series(&days, stretch);
            let stretches = days
                .iter()
                .zip(values)
                .filter_map(|(day, value)| value.map(|v| (day.day_key, v)))
                .collect::<Vec<_>>();
            compute_ib_stats_with_stretch(bars, session, ib_bars, weekday, &stretches)
        };
        insert_bounded_report(&self.ib_report_cache, key, report)
    }

    pub fn gap_fill_report(&self, bars: &[OhlcvBar]) -> Rc<GapFillStatsReport> {
        let key = format!(
            "{}:{}:{:?}:{}",
            self.data_revision,
            self.asset_idx,
            self.window,
            bars.len()
        );
        if let Some(report) = self.gap_fill_cache.borrow().get(&key) {
            return Rc::clone(report);
        }
        insert_bounded_report(&self.gap_fill_cache, key, compute_gap_fill_stats(bars))
    }

    pub fn opening_candle_report(
        &self,
        bars: &[OhlcvBar],
        ib_bars: usize,
    ) -> Rc<OpeningCandleStatsReport> {
        let key = format!(
            "{}:{}:{:?}:{}:{ib_bars}",
            self.data_revision,
            self.asset_idx,
            self.window,
            bars.len()
        );
        if let Some(report) = self.opening_candle_cache.borrow().get(&key) {
            return Rc::clone(report);
        }
        insert_bounded_report(
            &self.opening_candle_cache,
            key,
            compute_opening_candle_stats(bars, ib_bars),
        )
    }

    pub fn power_hour_report(
        &self,
        bars: &[OhlcvBar],
        weekday: Option<Weekday>,
    ) -> Rc<PowerHourStatsReport> {
        let key = format!(
            "{}:{}:{:?}:{}:{weekday:?}",
            self.data_revision,
            self.asset_idx,
            self.window,
            bars.len()
        );
        if let Some(report) = self.power_hour_cache.borrow().get(&key) {
            return Rc::clone(report);
        }
        insert_bounded_report(
            &self.power_hour_cache,
            key,
            compute_power_hour_report(bars, weekday),
        )
    }

    pub fn ensure_loaded(&mut self) {
        let asset_idx = self.asset_idx.min(FORTRESS_ASSETS.len() - 1);
        let key = CacheKey {
            asset_idx,
            window: self.window.into(),
        };
        if !self.cache.contains_key(&key) {
            let asset = FORTRESS_ASSETS[asset_idx];
            let result = load_fortress_bars(asset.symbol, self.window, None)
                .map(|bars| {
                    bars.into_iter()
                        .map(|b| OhlcvBar {
                            timestamp: b.timestamp,
                            open: b.open,
                            high: b.high,
                            low: b.low,
                            close: b.close,
                            volume: b.volume,
                        })
                        .collect()
                })
                .map_err(|e| e.to_string());
            self.cache.insert(key, result);
        }
        match self.cache.get(&key).expect("cache key inserted") {
            Ok(bars) => {
                self.error = None;
                let first = bars
                    .first()
                    .map(|b| date(b.timestamp))
                    .unwrap_or_else(|| "—".into());
                let last = bars
                    .last()
                    .map(|b| date(b.timestamp))
                    .unwrap_or_else(|| "—".into());
                self.source_label = format!(
                    "Fortress M5 · {} · {first} → {last}",
                    FORTRESS_ASSETS[asset_idx].symbol
                );
            }
            Err(e) => {
                self.error = Some(format!("Fortress data unavailable: {e}"));
                self.source_label = format!("Fortress M5 · {}", FORTRESS_ASSETS[asset_idx].symbol);
            }
        }
    }
    pub fn bars(&self) -> Option<&[OhlcvBar]> {
        let key = CacheKey {
            asset_idx: self.asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: self.window.into(),
        };
        self.cache
            .get(&key)
            .and_then(|r| r.as_ref().ok())
            .map(Vec::as_slice)
    }
}
fn date(ts: i64) -> String {
    let z = ts.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}
pub fn pct_str(n: usize, total: usize) -> String {
    if total == 0 {
        "0.0%".into()
    } else {
        format!("{:.1}%", n as f64 * 100.0 / total as f64)
    }
}
fn price(v: f64) -> String {
    if v.abs() >= 1000. {
        format!("{v:.2}")
    } else {
        format!("{v:.5}")
    }
}
fn card(title: &str, value: String, sub: String) -> impl IntoElement {
    div()
        .flex_1()
        .min_w(px(120.))
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(div().text_xs().text_color(MUTED).child(title.to_string()))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(TEXT)
                .child(value),
        )
        .child(div().text_xs().text_color(MUTED).child(sub))
}
fn bar_row(label: &str, count: usize, total: usize, color: Rgba) -> impl IntoElement {
    let pct = if total == 0 {
        0.0
    } else {
        count as f32 * 100.0 / total as f32
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .py_1()
        .child(
            div()
                .w(px(144.))
                .text_sm()
                .text_color(TEXT)
                .child(label.to_string()),
        )
        .child(
            div().flex_1().h(px(9.)).rounded_full().bg(ROW_ALT).child(
                div()
                    .h(px(9.))
                    .w(relative(pct.min(100.) / 100.))
                    .rounded_full()
                    .bg(color),
            ),
        )
        .child(
            div()
                .w(px(110.))
                .text_right()
                .text_xs()
                .text_color(MUTED)
                .child(format!("{}  ({count} / {total})", pct_str(count, total))),
        )
}
fn date_key(d: i64) -> String {
    date(d * 86400)
}
// Renders the full stats body; each report is an optional distinct section
// input, so a params struct would not simplify the call sites.
#[allow(clippy::too_many_arguments)]
pub fn render_body(
    report: Option<&IbStatsReport>,
    all_report: Option<&IbStatsReport>,
    ib_bars: usize,
    error: Option<&str>,
    source: &str,
    session: IbSession,
    day_by_day_open: bool,
    study: StatsStudy,
    gap_report: Option<&GapFillStatsReport>,
    opening_report: Option<&OpeningCandleStatsReport>,
    power_hour_report: Option<&PowerHourStatsReport>,
    volatility_breakout_report: Option<&VolatilityBreakoutStatsReport>,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    if study == StatsStudy::GapFill {
        return render_extra(source, error, ExtraReport::Gap(gap_report));
    }
    if study == StatsStudy::OpeningCandle {
        return render_extra(source, error, ExtraReport::Opening(opening_report, ib_bars));
    }
    if study == StatsStudy::PowerHour {
        return render_extra(source, error, ExtraReport::PowerHour(power_hour_report));
    }
    if study == StatsStudy::VolatilityBreakout {
        return render_volatility_breakout(source, error, volatility_breakout_report);
    }
    let metadata = source
        .split_once(" → ")
        .map(|(prefix, range)| {
            format!(
                "{prefix} · {} IB{} ({}m) · {range}",
                session.label(),
                ib_bars,
                ib_bars * 5
            )
        })
        .unwrap_or_else(|| {
            format!(
                "{source} · {} IB{} ({}m)",
                session.label(),
                ib_bars,
                ib_bars * 5
            )
        });
    let root = div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata));
    if let Some(e) = error {
        return root.child(
            div()
                .p_3()
                .rounded_md()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .child(e.to_string()),
        );
    }
    let Some(r) = report else {
        return root.child(
            div()
                .p_3()
                .text_color(MUTED)
                .child("No Fortress bars available for this selection."),
        );
    };
    let decision = all_report.map(|a| compute_ib_decision_stats(a, r));
    let (likely, p) = if r.total_days == 0 {
        ("No Break", 0)
    } else {
        [
            ("Single Up", r.single_up),
            ("Single Down", r.single_down),
            ("Double Break", r.double_break),
            ("No Break", r.no_break),
        ]
        .into_iter()
        .max_by_key(|x| x.1)
        .unwrap()
    };
    let kpis = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(card(
            "Sample Days",
            r.total_days.to_string(),
            format!("IB{ib_bars} · {}m", ib_bars * 5),
        ))
        .child(card(
            "Avg IB Range",
            price(r.avg_ib_range),
            "Fortress M5".into(),
        ))
        .child(card(
            "Most Likely Outcome",
            likely.into(),
            pct_str(p, r.total_days),
        ))
        .child(card(
            "Double Break %",
            pct_str(r.double_break, r.total_days),
            format!("{} days", r.double_break),
        ));
    let by_color = compute_ib_by_color(r);
    let color_card = |title: &str, counts: IbColorBreakdown| {
        let total = counts.total;
        let segments = [
            ("Single High", counts.single_up, 0x1f8fff),
            ("Single Low", counts.single_down, 0x334155),
            ("Double Break", counts.double_break, 0xcbd5e1),
            ("No Break", counts.no_break, 0x64748b),
        ];
        let bar = segments.into_iter().fold(
            div()
                .flex()
                .flex_col()
                .w(px(100.))
                .h(px(180.))
                .rounded_md()
                .overflow_hidden(),
            |bar, (_label, count, color)| {
                let share = if total == 0 {
                    0.
                } else {
                    count as f32 / total as f32
                };
                bar.when(share > 0., |bar| {
                    bar.child(
                        div()
                            .w_full()
                            .h(relative(share))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(if color == 0xcbd5e1 {
                                rgb(0x334155)
                            } else {
                                rgb(0xffffff)
                            })
                            .bg(rgb(color))
                            .child(if share >= 0.10 {
                                format!("{:.0}%", share * 100.)
                            } else {
                                String::new()
                            }),
                    )
                })
            },
        );
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if title == "Bullish IB" {
                        rgb(0x4ade80)
                    } else {
                        rgb(0xf87171)
                    })
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(if title == "Bullish IB" {
                                rgb(0x4ade80)
                            } else {
                                rgb(0xf87171)
                            }),
                    )
                    .child(title.to_string()),
            )
            .child(bar)
            .child(
                div()
                    .text_xs()
                    .text_color(MUTED)
                    .child(format!("n={total}")),
            )
    };
    let legend = [
        ("Single High", 0x1f8fff),
        ("Single Low", 0x334155),
        ("Double Break", 0xcbd5e1),
        ("No Break", 0x64748b),
    ]
    .into_iter()
    .fold(
        div().flex().flex_row().flex_wrap().justify_center().gap_2(),
        |row, (label, color)| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                    .child(div().text_xs().text_color(MUTED).child(label)),
            )
        },
    );
    let frequency_group = |label: &str, c: IbColorBreakdown| {
        let rows = [
            ("Single High", c.single_up),
            ("Single Low", c.single_down),
            ("Double Break", c.double_break),
            ("No Break", c.no_break),
        ];
        rows.into_iter()
            .fold(
                div().flex().flex_col().gap_1().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if label == "Bullish IB" {
                            rgb(0x4ade80)
                        } else {
                            rgb(0xf87171)
                        })
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(if label == "Bullish IB" {
                                    rgb(0x4ade80)
                                } else {
                                    rgb(0xf87171)
                                }),
                        )
                        .child(label.to_string()),
                ),
                |el, (name, count)| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(MUTED)
                            .child(div().flex_1().child(name))
                            .child(div().w(px(64.)).text_right().child(count.to_string()))
                            .child(div().w(px(48.)).text_right().child(pct_str(count, c.total))),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child(div().flex_1().child("Total"))
                    .child(div().w(px(64.)).text_right().child(c.total.to_string()))
                    .child(
                        div()
                            .w(px(48.))
                            .text_right()
                            .child(pct_str(c.total, c.total)),
                    ),
            )
    };
    let color_panel = div()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            div()
                .flex_1()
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
                        .text_color(TEXT)
                        .child("IB by Color"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_end()
                        .justify_center()
                        .gap_6()
                        .child(color_card("Bullish IB", by_color.green))
                        .child(color_card("Bearish IB", by_color.red)),
                )
                .child(legend),
        )
        .child(
            div()
                .flex_1()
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
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Insights Frequency"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child(div().flex_1().child("Category"))
                        .child(div().w(px(64.)).text_right().child("Frequency"))
                        .child(div().w(px(48.)).text_right().child("%")),
                )
                .child(frequency_group("Bullish IB", by_color.green))
                .child(frequency_group("Bearish IB", by_color.red))
                .when(by_color.doji.total > 0, |el| {
                    el.child(div().text_xs().text_color(MUTED).child(format!(
                        "Doji IBs: {} (excluded from Bullish/Bearish bars)",
                        by_color.doji.total
                    )))
                }),
        );
    let outcomes = div()
        .flex_1()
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
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child("Outcomes"),
        )
        .child(bar_row("Single Up", r.single_up, r.total_days, UP_FG))
        .child(bar_row("Single Down", r.single_down, r.total_days, DOWN_FG))
        .child(bar_row(
            "Double Break",
            r.double_break,
            r.total_days,
            ACCENT,
        ))
        .child(bar_row("No Break", r.no_break, r.total_days, MUTED));
    let extensions = div()
        .flex_1()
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
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child("Extensions"),
        )
        .child(bar_row("0.5x", r.ext_05x_hits, r.total_days, ACCENT))
        .child(bar_row("1.0x", r.ext_10x_hits, r.total_days, ACCENT))
        .child(bar_row("1.5x", r.ext_15x_hits, r.total_days, ACCENT))
        .child(bar_row("2.0x", r.ext_20x_hits, r.total_days, ACCENT));
    let shown = r.days.len().min(60);
    let caption = format!("Showing latest {shown} of {} days", r.days.len());
    let headers = [
        ("Date", 80.),
        ("Day", 42.),
        ("IB High", 78.),
        ("IB Low", 78.),
        ("Range", 78.),
        ("Outcome", 110.),
        ("Ext", 145.),
    ]
    .into_iter()
    .fold(
        div().flex().flex_row().gap_1().p_2().bg(ROW_ALT),
        |row, (name, w)| {
            row.child(
                div()
                    .w(px(w))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child(name),
            )
        },
    );
    let rows = r
        .days
        .iter()
        .take(60)
        .fold(div().flex().flex_col(), |list, d| {
            let outcome = match d.outcome {
                IbOutcome::SingleUp => "Single Up",
                IbOutcome::SingleDown => "Single Down",
                IbOutcome::DoubleBreak => "Double Break",
                IbOutcome::NoBreak => "No Break",
            };
            let ext = [d.ext_05x, d.ext_10x, d.ext_15x, d.ext_20x]
                .iter()
                .map(|v| if *v { "●" } else { "○" })
                .collect::<Vec<_>>()
                .join(" ");
            list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .w(px(80.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(date_key(d.date_key)),
                    )
                    .child(
                        div()
                            .w(px(42.))
                            .text_xs()
                            .text_color(MUTED)
                            .child(format!("{:?}", d.weekday)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_high)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_low)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_range)),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .text_xs()
                            .text_color(if matches!(d.outcome, IbOutcome::SingleUp) {
                                UP_FG
                            } else if matches!(d.outcome, IbOutcome::SingleDown) {
                                DOWN_FG
                            } else {
                                ACCENT
                            })
                            .child(outcome),
                    )
                    .child(div().w(px(145.)).text_xs().text_color(ACCENT).child(ext)),
            )
        });
    let mut table = div()
        .flex()
        .flex_col()
        .min_h(px(150.))
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .p_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Day by day"),
                )
                .child(div().text_xs().text_color(MUTED).child(caption)),
        )
        .child(headers)
        .child(rows);
    let should = div()
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .text_color(TEXT)
        .child("Should I Trade Today?");
    let mut decision_rows = div().flex().flex_col().gap_2().child(should);
    if let Some(d) = decision {
        let bucket_card = |title: &str, c: bajang_core::ib_stats::DecisionCounts, latest: bool| {
            div()
                .flex_1()
                .p_3()
                .rounded_lg()
                .bg(if latest { UP_BG } else { CARD })
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(title.to_string()),
                )
                .child(div().text_xs().text_color(MUTED).child(format!(
                    "Single {} · Double {} · 1.0x {} · n {}",
                    pct_str(c.single_break_count, c.count),
                    pct_str(c.double_break_count, c.count),
                    pct_str(c.ext_10x_count, c.count),
                    c.count
                )))
        };
        let latest = d
            .latest_bucket
            .map(|b| {
                format!(
                    "Latest: {:?} (P{:.0})",
                    b,
                    d.latest_percentile.unwrap_or(0.)
                )
            })
            .unwrap_or_else(|| "Latest: —".into());
        let size = div()
            .flex_1()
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
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(TEXT)
                            .child("IB Size Edge"),
                    )
                    .child(div().text_xs().text_color(ACCENT).child(latest)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(bucket_card(
                        "Small",
                        d.small,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Small)
                        ),
                    ))
                    .child(bucket_card(
                        "Medium",
                        d.medium,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Medium)
                        ),
                    ))
                    .child(bucket_card(
                        "Large",
                        d.large,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Large)
                        ),
                    )),
            );
        let fb = d.first_break;
        let hold = |label: &str, total: usize, held: usize, reversed: usize| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(TEXT).child(format!(
                    "{label} → {} hold / {} reverse (n {total})",
                    pct_str(held, total),
                    pct_str(reversed, total)
                )))
                .child(
                    div().flex().h(px(8.)).rounded_full().bg(ROW_ALT).child(
                        div()
                            .h(px(8.))
                            .w(relative(if total == 0 {
                                0.
                            } else {
                                held as f32 / total as f32
                            }))
                            .rounded_full()
                            .bg(UP_FG),
                    ),
                )
        };
        let first = div()
            .flex_1()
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
                    .text_color(TEXT)
                    .child("First-Break Hold vs. Reversal"),
            )
            .child(hold(
                "When Up breaks first",
                fb.up_first_total,
                fb.up_first_held,
                fb.up_first_reversed,
            ))
            .child(hold(
                "When Down breaks first",
                fb.down_first_total,
                fb.down_first_held,
                fb.down_first_reversed,
            ));
        let prior_row = |name: &str, c: bajang_core::ib_stats::PriorDayCounts, active: bool| {
            div()
                .flex()
                .justify_between()
                .px_1()
                .py_1()
                .rounded_sm()
                .bg(if active { UP_BG } else { CARD })
                .text_xs()
                .text_color(TEXT)
                .child(format!(
                    "{name}   {}   {}   {}   n {}",
                    pct_str(c.next_single, c.next_total),
                    pct_str(c.next_double, c.next_total),
                    pct_str(c.next_no_break, c.next_total),
                    c.next_total
                ))
        };
        let prior = div()
            .flex_1()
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
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child("Prior-Day Context"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(MUTED)
                    .child("After   Single %   Double %   No Break %   n"),
            )
            .child(prior_row(
                "Single Up",
                d.prior_single_up,
                matches!(d.latest_prior_outcome, Some(IbOutcome::SingleUp)),
            ))
            .child(prior_row(
                "Single Down",
                d.prior_single_down,
                matches!(d.latest_prior_outcome, Some(IbOutcome::SingleDown)),
            ))
            .child(prior_row(
                "Double Break",
                d.prior_double_break,
                matches!(d.latest_prior_outcome, Some(IbOutcome::DoubleBreak)),
            ))
            .child(prior_row(
                "No Break",
                d.prior_no_break,
                matches!(d.latest_prior_outcome, Some(IbOutcome::NoBreak)),
            ));
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri"];
        let weekday = d.weekdays.iter().enumerate().fold(
            div()
                .flex_1()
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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Weekday Edge"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Day   Single %   Double %   1.0x %   n"),
                ),
            |el, (i, (_, c))| {
                el.child(div().text_xs().text_color(TEXT).child(format!(
                    "{}   {}   {}   {}   n {}",
                    names[i],
                    pct_str(c.single_break_count, c.count),
                    pct_str(c.double_break_count, c.count),
                    pct_str(c.ext_10x_count, c.count),
                    c.count
                )))
            },
        );
        decision_rows = decision_rows
            .child(div().flex().flex_row().gap_2().child(size).child(first))
            .child(div().flex().flex_row().gap_2().child(prior).child(weekday));
    }
    let toggle = div()
        .id("day-by-day-toggle")
        .px_3()
        .py_2()
        .rounded_md()
        .bg(ROW_ALT)
        .text_sm()
        .text_color(TEXT)
        .cursor_pointer()
        .child(if day_by_day_open {
            "Hide Day by day".to_string()
        } else {
            format!("Show Day by day ({})", r.days.len())
        })
        .on_click(on_toggle);
    table = table.when(!day_by_day_open, |el| {
        el.child(div().h(px(0.)).overflow_hidden())
    });
    root.child(kpis)
        .child(color_panel)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(outcomes)
                .child(extensions),
        )
        .child(decision_rows)
        .child(toggle)
        .when(day_by_day_open, |el| el.child(table))
}

fn render_volatility_breakout(
    source: &str,
    error: Option<&str>,
    report: Option<&VolatilityBreakoutStatsReport>,
) -> Stateful<Div> {
    let root = div()
        .id("vb-stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(
            div()
                .text_xs()
                .text_color(MUTED)
                .child(format!("{source} · completed selected sessions")),
        );
    if let Some(e) = error {
        return root.child(
            div()
                .p_3()
                .rounded_md()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .child(e.to_string()),
        );
    }
    let Some(r) = report else {
        return root.child(
            div()
                .p_3()
                .text_color(MUTED)
                .child("No completed sessions available for this selection."),
        );
    };
    let pct = |n: usize| {
        if r.total_sessions == 0 {
            "0.0%".to_string()
        } else {
            format!("{:.1}%", n as f64 * 100.0 / r.total_sessions as f64)
        }
    };
    let mut root = root.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(card(
                "Sessions evaluated",
                r.total_sessions.to_string(),
                format!("{} triggered · {}", r.triggered, pct(r.triggered)),
            ))
            .child(card(
                "Up-only / Down-only",
                format!("{} / {}", r.up_only, r.down_only),
                format!("{} / {}", pct(r.up_only), pct(r.down_only)),
            ))
            .child(card(
                "Double Break / No Break",
                format!("{} / {}", r.double_break, r.no_break),
                format!("{} / {}", pct(r.double_break), pct(r.no_break)),
            ))
            .child(card(
                "Total return (price points)",
                format!("{:+.5}", r.total_return),
                format!("{} trades · mean {:+.5} points", r.trades, r.mean_trade),
            ))
            .child(card(
                "Win Rate",
                format!("{:.1}%", r.win_rate),
                format!("{} winning trades", r.wins),
            ))
            .child(card(
                "Top 10 days share",
                r.top10_share
                    .map(|x| format!("{x:.1}%"))
                    .unwrap_or_else(|| "—".into()),
                "share of total net profit".into(),
            )),
    );
    let heading = |s: &str| {
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(MUTED)
            .child(s.to_string())
    };
    let mut table = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(heading("Year-by-year performance"))
        .child(
            div()
                .flex()
                .justify_between()
                .text_xs()
                .text_color(MUTED)
                .child(
                    "Year · Sessions · Triggered · Up · Down · Double · None · Net · Mean · Win%",
                ),
        );
    for y in &r.years {
        let rate = if y.trades == 0 {
            0.0
        } else {
            y.wins as f64 * 100.0 / y.trades as f64
        };
        let mean = if y.trades == 0 {
            0.0
        } else {
            y.total_return / y.trades as f64
        };
        table = table.child(
            div()
                .flex()
                .justify_between()
                .text_xs()
                .text_color(TEXT)
                .child(format!(
                    "{} · {} · {} · {} · {} · {} · {} · {:+.5} · {:+.5} · {:.1}%",
                    y.year,
                    y.sessions,
                    y.triggered,
                    y.up_only,
                    y.down_only,
                    y.double_break,
                    y.no_break,
                    y.total_return,
                    mean,
                    rate
                )),
        );
    }
    root = root.child(table);
    root
}

enum ExtraReport<'a> {
    Gap(Option<&'a GapFillStatsReport>),
    Opening(Option<&'a OpeningCandleStatsReport>, usize),
    PowerHour(Option<&'a PowerHourStatsReport>),
}

fn render_extra(source: &str, error: Option<&str>, report: ExtraReport<'_>) -> Stateful<Div> {
    let (metadata, cards, bars, note) = match report {
        ExtraReport::Gap(r) => {
            let metadata = format!("{source} · UTC trading days");
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Total Days",
                    r.total_days.to_string(),
                    "UTC trading days".into(),
                ))
                .child(card(
                    "Gap Up / Down",
                    format!("{} / {}", r.gap_up, r.gap_down),
                    format!("{} flat", r.flat),
                ))
                .child(card(
                    "100% Fill %",
                    pct_str(r.filled_100, r.total_days),
                    format!("{} / {}", r.filled_100, r.total_days),
                ))
                .child(card(
                    "Avg Gap Size",
                    price(r.avg_gap_size),
                    "Fortress M5".into(),
                ));
            let bars = div()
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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Gap Direction & Fill Rates"),
                )
                .child(bar_row("Gap Up %", r.gap_up, r.total_days, UP_FG))
                .child(bar_row("Gap Down %", r.gap_down, r.total_days, DOWN_FG))
                .child(bar_row("Flat %", r.flat, r.total_days, MUTED))
                .child(bar_row("50% Fill", r.filled_50, r.total_days, ACCENT))
                .child(bar_row("75% Fill", r.filled_75, r.total_days, ACCENT))
                .child(bar_row("100% Fill", r.filled_100, r.total_days, ACCENT));
            (
                metadata,
                cards,
                bars,
                "Gap Fill uses UTC trading days and skips weekends.",
            )
        }
        ExtraReport::Opening(r, ib_bars) => {
            let metadata = format!("{source} · IB{ib_bars} · {}m", ib_bars * 5);
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let cont_total = r.bullish + r.bearish;
            let cont_count = r.bullish_continued + r.bearish_continued;
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Total Days",
                    r.total_days.to_string(),
                    format!("IB{ib_bars} · {}m", ib_bars * 5),
                ))
                .child(card(
                    "Bullish %",
                    pct_str(r.bullish, r.total_days),
                    format!("{} / {}", r.bullish, r.total_days),
                ))
                .child(card(
                    "Bearish %",
                    pct_str(r.bearish, r.total_days),
                    format!("{} / {}", r.bearish, r.total_days),
                ))
                .child(card(
                    "Avg Continuation %",
                    pct_str(cont_count, cont_total),
                    format!("{cont_count} / {cont_total}"),
                ));
            let bars = div()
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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Opening Candle Outcomes"),
                )
                .child(bar_row("Bullish %", r.bullish, r.total_days, UP_FG))
                .child(bar_row("Bearish %", r.bearish, r.total_days, DOWN_FG))
                .child(bar_row("Doji %", r.doji, r.total_days, MUTED))
                .child(bar_row(
                    "Bullish Continued %",
                    r.bullish_continued,
                    r.bullish,
                    UP_FG,
                ))
                .child(bar_row(
                    "Bearish Continued %",
                    r.bearish_continued,
                    r.bearish,
                    DOWN_FG,
                ));
            (
                metadata,
                cards,
                bars,
                "Opening Candle uses the DST-aware New York 09:30–16:00 ET session.",
            )
        }
        ExtraReport::PowerHour(r) => {
            let weekday = r.and_then(|report| report.weekday).map(|day| match day {
                Weekday::Mon => "Mon",
                Weekday::Tue => "Tue",
                Weekday::Wed => "Wed",
                Weekday::Thu => "Thu",
                Weekday::Fri => "Fri",
            });
            let metadata = weekday.map_or_else(
                || format!("{source} · Power Hour · all weekdays"),
                |day| format!("{source} · Power Hour · {day}"),
            );
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let s = r.summary;
            let broke_any = s.broke_high + s.broke_low + s.broke_both;
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Sample Days",
                    s.total_days.to_string(),
                    "Trading dates with reference range".into(),
                ))
                .child(card(
                    "Any Breakout",
                    pct_str(broke_any, s.total_days),
                    format!("{} / {} days", broke_any, s.total_days),
                ))
                .child(card(
                    "Broke Both Sides",
                    pct_str(s.broke_both, s.total_days),
                    format!("{} / {} days", s.broke_both, s.total_days),
                ))
                .child(card(
                    "No Break",
                    pct_str(s.no_break, s.total_days),
                    format!("{} / {} days", s.no_break, s.total_days),
                ));
            let bars = div()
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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Power Hour Breakout Outcomes"),
                )
                .child(bar_row(
                    "Broke High Only",
                    s.broke_high,
                    s.total_days,
                    UP_FG,
                ))
                .child(bar_row(
                    "Broke Low Only",
                    s.broke_low,
                    s.total_days,
                    DOWN_FG,
                ))
                .child(bar_row(
                    "Broke Both Sides",
                    s.broke_both,
                    s.total_days,
                    ACCENT,
                ))
                .child(bar_row("No Break", s.no_break, s.total_days, MUTED));
            (
                metadata,
                cards,
                bars,
                "Reference range 09:30–15:00 ET; Power Hour 15:00–16:00 ET. UTC-derived US DST: EDT UTC−4, EST UTC−5; closes beyond the range count, wick-only pokes do not.",
            )
        }
    };
    div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata))
        .child(cards)
        .child(bars)
        .child(div().text_xs().text_color(MUTED).child(note))
}

fn extra_empty(metadata: String, error: Option<&str>) -> Stateful<Div> {
    let root = div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata));
    if let Some(e) = error {
        root.child(
            div()
                .p_3()
                .rounded_md()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .child(e.to_string()),
        )
    } else {
        root.child(
            div()
                .p_3()
                .text_color(MUTED)
                .child("No Fortress bars available for this selection."),
        )
    }
}
#[cfg(test)]
mod tests {
    use crate::stats_view::{pct_str, BreakoutFilter, ReferenceAnchor, StatsStudy, StretchSpec};
    use bajang_core::indicators::OhlcvBar;

    #[test]
    fn stats_report_cache_reuses_dropdown_renders_and_keys_parameters() {
        let mut state = crate::stats_view::StatsState::default();
        let bars = vec![OhlcvBar {
            timestamp: 1_767_225_600,
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: 1.0,
        }];
        let first = state.volatility_breakout_report(
            &bars,
            crate::stats_view::SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
            BreakoutFilter::None,
        );
        let after_dropdown = state.volatility_breakout_report(
            &bars,
            crate::stats_view::SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
            BreakoutFilter::None,
        );
        assert!(std::rc::Rc::ptr_eq(&first, &after_dropdown));

        let changed_filter = state.volatility_breakout_report(
            &bars,
            crate::stats_view::SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
            BreakoutFilter::Nr4,
        );
        assert!(!std::rc::Rc::ptr_eq(&first, &changed_filter));

        state.cache_result(0, crate::stats_view::StatsWindow::OneYear, Ok(bars.clone()));
        state.cache_result(
            1,
            crate::stats_view::StatsWindow::ThreeYears,
            Ok(bars.clone()),
        );
        let changed_data = state.volatility_breakout_report(
            &bars,
            crate::stats_view::SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.5 },
            BreakoutFilter::None,
        );
        assert!(!std::rc::Rc::ptr_eq(&first, &changed_data));

        let ib = state.ib_report(
            &bars,
            crate::stats_view::IbSession::NewYork,
            12,
            None,
            StretchSpec::None,
        );
        assert!(std::rc::Rc::ptr_eq(
            &ib,
            &state.ib_report(
                &bars,
                crate::stats_view::IbSession::NewYork,
                12,
                None,
                StretchSpec::None,
            )
        ));
        let gap = state.gap_fill_report(&bars);
        assert!(std::rc::Rc::ptr_eq(&gap, &state.gap_fill_report(&bars)));
        let opening = state.opening_candle_report(&bars, 12);
        assert!(std::rc::Rc::ptr_eq(
            &opening,
            &state.opening_candle_report(&bars, 12)
        ));
        let power = state.power_hour_report(&bars, None);
        assert!(std::rc::Rc::ptr_eq(
            &power,
            &state.power_hour_report(&bars, None)
        ));

        // Replacing a non-active asset/window cache entry must invalidate the
        // report caches too, even though the visible selection did not change.
        state.cache_result(
            1,
            crate::stats_view::StatsWindow::ThreeYears,
            Ok(bars.clone()),
        );
        assert!(!std::rc::Rc::ptr_eq(
            &ib,
            &state.ib_report(
                &bars,
                crate::stats_view::IbSession::NewYork,
                12,
                None,
                StretchSpec::None,
            )
        ));
        assert!(!std::rc::Rc::ptr_eq(&gap, &state.gap_fill_report(&bars)));
        assert!(!std::rc::Rc::ptr_eq(
            &opening,
            &state.opening_candle_report(&bars, 12)
        ));
        assert!(!std::rc::Rc::ptr_eq(
            &power,
            &state.power_hour_report(&bars, None)
        ));
    }

    #[test]
    fn report_cache_insertions_evict_at_the_shared_capacity() {
        let cache = std::cell::RefCell::new(std::collections::HashMap::new());
        for i in 0..=crate::stats_view::MAX_STATS_REPORT_CACHE_ENTRIES {
            crate::stats_view::insert_bounded_report(&cache, i.to_string(), i);
        }
        let cache = cache.borrow();
        assert!(cache.len() <= crate::stats_view::MAX_STATS_REPORT_CACHE_ENTRIES);
        assert!(!cache.contains_key("0"));
    }

    #[test]
    fn study_defaults_to_ib() {
        assert_eq!(StatsStudy::default(), StatsStudy::Ib);
    }
    #[test]
    fn pct_formatting() {
        assert_eq!(pct_str(0, 0), "0.0%");
        assert_eq!(pct_str(3, 4), "75.0%");
    }

    #[test]
    fn power_hour_report_handles_empty_bars_and_weekday_filter() {
        let report = crate::stats_view::compute_power_hour_report(
            &[],
            Some(crate::stats_view::Weekday::Mon),
        );
        assert_eq!(report.summary.total_days, 0);
        assert_eq!(
            pct_str(report.summary.broke_both, report.summary.total_days),
            "0.0%"
        );
    }

    #[test]
    fn volatility_breakout_aggregation_rolls_up_hits_years_and_concentration() {
        use crate::stats_view::{
            aggregate_volatility_breakout_days, BreakoutOutcome as O, BreakoutTradeDay as D,
        };
        let mut days = vec![
            D {
                date: 1,
                year: 2023,
                outcome: O::UpOnly,
                return_points: Some(10.0),
            },
            D {
                date: 2,
                year: 2023,
                outcome: O::DownOnly,
                return_points: Some(2.0),
            },
            D {
                date: 3,
                year: 2023,
                outcome: O::DoubleBreak,
                return_points: Some(-1.0),
            },
            D {
                date: 4,
                year: 2023,
                outcome: O::NoBreak,
                return_points: None,
            },
            D {
                date: 5,
                year: 2024,
                outcome: O::UpOnly,
                return_points: Some(3.0),
            },
        ];
        for i in 0..10 {
            days.push(D {
                date: 6 + i,
                year: 2024,
                outcome: O::DownOnly,
                return_points: Some(0.5),
            });
        }
        let r = aggregate_volatility_breakout_days(days);
        assert_eq!(
            (
                r.total_sessions,
                r.triggered,
                r.up_only,
                r.down_only,
                r.double_break,
                r.no_break
            ),
            (15, 14, 2, 11, 1, 1)
        );
        assert_eq!(r.trades, 14);
        assert_eq!(r.wins, 13);
        assert!((r.win_rate - 13.0 / 14.0 * 100.0).abs() < 1e-9);
        assert_eq!(r.years.len(), 2);
        assert_eq!(r.years[0].year, 2023);
        assert_eq!(r.years[0].sessions, 4);
        assert_eq!(r.years[0].triggered, 3);
        assert!((r.top10_share.unwrap() - 18.5 / 19.0 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn volatility_breakout_aggregation_handles_empty_and_short_input() {
        use crate::stats_view::{
            aggregate_volatility_breakout_days, compute_volatility_breakout_report,
        };
        let r = aggregate_volatility_breakout_days(Vec::new());
        assert_eq!(r.total_sessions, 0);
        assert_eq!(r.trades, 0);
        assert_eq!(r.win_rate, 0.0);
        assert_eq!(r.top10_share, None);
        let short = vec![OhlcvBar {
            timestamp: 0,
            open: 1.0,
            high: 1.0,
            low: 1.0,
            close: 1.0,
            volume: 1.0,
        }];
        let r = compute_volatility_breakout_report(
            &short,
            bajang_core::sessions::SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::None,
            BreakoutFilter::None,
        );
        assert_eq!(r.total_sessions, 0);
        assert!(r.days.is_empty());
    }

    #[test]
    fn volatility_breakout_top10_share_is_undefined_for_negative_net_profit() {
        use crate::stats_view::{
            aggregate_volatility_breakout_days, BreakoutOutcome, BreakoutTradeDay,
        };
        let report = aggregate_volatility_breakout_days(vec![BreakoutTradeDay {
            date: 1,
            year: 2024,
            outcome: BreakoutOutcome::DownOnly,
            return_points: Some(-2.5),
        }]);
        assert_eq!(report.total_return, -2.5);
        assert_eq!(report.top10_share, None);
    }

    #[test]
    fn volatility_breakout_report_uses_pair_window_and_directional_close_returns() {
        use crate::stats_view::compute_volatility_breakout_report;
        use bajang_core::sessions::{session_pair_bounds_utc, SessionPair};
        fn date(y: i64, m: i64, d: i64) -> i64 {
            let y = if m <= 2 { y - 1 } else { y };
            let era = (if y >= 0 { y } else { y - 399 }) / 400;
            let yoe = y - era * 400;
            let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
            era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
        }
        let mut bars = Vec::new();
        for (day, open, high, low, close) in [
            (2, 100.0, 110.0, 90.0, 100.0),
            (3, 100.0, 106.0, 99.0, 107.0),
            (4, 100.0, 101.0, 94.0, 92.0),
            (5, 100.0, 106.0, 94.0, 104.0),
            (8, 100.0, 102.0, 98.0, 100.0),
        ] {
            let (start, end) = session_pair_bounds_utc(SessionPair::UsRth, date(2024, 1, day));
            bars.push(OhlcvBar {
                timestamp: start,
                open,
                high,
                low,
                close: open,
                volume: 1.0,
            });
            bars.push(OhlcvBar {
                timestamp: end - 300,
                open,
                high,
                low,
                close,
                volume: 1.0,
            });
        }
        let r = compute_volatility_breakout_report(
            &bars,
            SessionPair::UsRth,
            ReferenceAnchor::TodayOpen,
            StretchSpec::WilliamsPriorDayRange { multiple: 0.25 },
            BreakoutFilter::None,
        );
        assert_eq!(
            (
                r.total_sessions,
                r.triggered,
                r.up_only,
                r.down_only,
                r.double_break,
                r.no_break
            ),
            (4, 3, 1, 1, 1, 1)
        );
        assert_eq!(r.trades, 3);
        assert!((r.total_return - 10.5).abs() < 1e-8);
        assert_eq!(r.years.len(), 1);
        assert_eq!(r.years[0].year, 2024);
    }
}
