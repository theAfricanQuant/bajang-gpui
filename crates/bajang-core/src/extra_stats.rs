//! Pure std multi-year statistical summary engines.
//!
//! Two engines live here:
//! * [`compute_gap_fill_stats`] — UTC-day gap statistics (gap direction,
//!   size, and 50% / 75% / 100% intrabar retracement fills), skipping
//!   weekends.
//! * [`compute_opening_candle_stats`] — New York 09:30–16:00 ET opening
//!   candle continuation statistics, DST-aware, skipping weekends.
//!
//! Nothing here panics on empty, single-day, non-finite, or unsorted input.

use crate::gap_fill::GapDirection;
use crate::indicators::OhlcvBar;
use crate::patterns::CandleDirection;

const DAY: i64 = 86_400;

// ---- civil-date helpers (pure std, no chrono) ----

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 0 = Sunday .. 6 = Saturday, for a UTC day key.
fn weekday(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}

fn is_weekend(day: i64) -> bool {
    let w = weekday(day);
    w == 0 || w == 6
}

fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = 1 + (7 - weekday(days_from_civil(y, m, 1))) % 7;
    first + 7 * (n - 1)
}

/// True when `ts` falls inside the US DST window (2nd Sun Mar 07:00 UTC
/// through 1st Sun Nov 06:00 UTC).
fn us_dst(ts: i64) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    let start = days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600;
    let end = days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600;
    ts >= start && ts < end
}

/// New York offset from UTC in seconds: -4 (EDT) or -5 (EST).
fn ny_offset(ts: i64) -> i64 {
    if us_dst(ts) { -4 * 3600 } else { -5 * 3600 }
}

fn finite_prices(b: &OhlcvBar) -> bool {
    b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
}

// ---- Gap Fill multi-day stats ----

/// Per-day gap-fill summary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapFillDayRow {
    pub date_key: i64,
    pub direction: GapDirection,
    pub gap_size: f64,
    pub filled_50: bool,
    pub filled_75: bool,
    pub filled_100: bool,
}

/// Aggregate gap-fill statistics over all consecutive weekday pairs.
#[derive(Debug, Clone, PartialEq)]
pub struct GapFillStatsReport {
    pub total_days: usize,
    pub gap_up: usize,
    pub gap_down: usize,
    pub flat: usize,
    pub filled_50: usize,
    pub filled_75: usize,
    pub filled_100: usize,
    pub avg_gap_size: f64,
    /// Most-recent-first.
    pub days: Vec<GapFillDayRow>,
}

/// Multi-day gap-fill statistics over UTC days, skipping weekends.
///
/// For each consecutive pair of trading days present in the data, compares
/// the later day's first open against the earlier day's last close. A gap
/// up fills downward toward the prior close (touch when `low <= target`);
/// a gap down fills upward (touch when `high >= target`). Flat days count
/// as `flat` with `filled_* == false`. Non-finite bars are ignored and the
/// input need not be pre-sorted.
pub fn compute_gap_fill_stats(bars: &[OhlcvBar]) -> GapFillStatsReport {
    let mut rows: Vec<GapFillDayRow> = Vec::new();
    let mut valid: Vec<OhlcvBar> = bars.iter().copied().filter(finite_prices).collect();
    valid.sort_by_key(|b| b.timestamp);

    // Unique weekday day keys, ascending.
    let mut day_keys: Vec<i64> = Vec::new();
    for b in &valid {
        let d = b.timestamp.div_euclid(DAY);
        if !is_weekend(d) && !day_keys.contains(&d) {
            day_keys.push(d);
        }
    }
    day_keys.sort();

    let mut sum_gap = 0.0;
    for pair in day_keys.windows(2) {
        let (prior_day, day) = (pair[0], pair[1]);
        let day_bars: Vec<OhlcvBar> = valid
            .iter()
            .copied()
            .filter(|b| b.timestamp.div_euclid(DAY) == day)
            .collect();
        let prior_close = valid
            .iter()
            .filter(|b| b.timestamp.div_euclid(DAY) == prior_day)
            .map(|b| b.close)
            .next_back()
            .unwrap_or(f64::NAN);
        let open = day_bars.first().map(|b| b.open).unwrap_or(f64::NAN);
        if !(open.is_finite() && prior_close.is_finite()) {
            continue;
        }
        let (direction, gap_size) = if open > prior_close {
            (GapDirection::Up, open - prior_close)
        } else if open < prior_close {
            (GapDirection::Down, prior_close - open)
        } else {
            (GapDirection::Flat, 0.0)
        };
        let mut filled_50 = false;
        let mut filled_75 = false;
        let mut filled_100 = false;
        if direction != GapDirection::Flat && gap_size > 0.0 {
            let t50 = match direction {
                GapDirection::Up => prior_close + gap_size * 0.50,
                _ => prior_close - gap_size * 0.50,
            };
            let t75 = match direction {
                GapDirection::Up => prior_close + gap_size * 0.75,
                _ => prior_close - gap_size * 0.75,
            };
            for b in &day_bars {
                let touch = |target: f64| match direction {
                    GapDirection::Down => b.high >= target,
                    _ => b.low <= target,
                };
                filled_50 |= touch(t50);
                filled_75 |= touch(t75);
                filled_100 |= touch(prior_close);
            }
        }
        rows.push(GapFillDayRow {
            date_key: day,
            direction,
            gap_size,
            filled_50,
            filled_75,
            filled_100,
        });
        sum_gap += gap_size;
    }

    rows.sort_by_key(|r| std::cmp::Reverse(r.date_key));
    let mut report = GapFillStatsReport {
        total_days: rows.len(),
        gap_up: 0,
        gap_down: 0,
        flat: 0,
        filled_50: 0,
        filled_75: 0,
        filled_100: 0,
        avg_gap_size: 0.0,
        days: rows,
    };
    for r in &report.days {
        match r.direction {
            GapDirection::Up => report.gap_up += 1,
            GapDirection::Down => report.gap_down += 1,
            GapDirection::Flat => report.flat += 1,
        }
        report.filled_50 += r.filled_50 as usize;
        report.filled_75 += r.filled_75 as usize;
        report.filled_100 += r.filled_100 as usize;
    }
    if report.total_days > 0 {
        report.avg_gap_size = sum_gap / report.total_days as f64;
    }
    report
}

// ---- Opening Candle Continuation multi-day stats ----

/// Per-day opening-candle summary (New York session, local date key).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpeningCandleDayRow {
    pub date_key: i64,
    pub direction: CandleDirection,
    pub opening_open: f64,
    pub opening_close: f64,
    pub session_close: f64,
    /// `None` for doji candles; otherwise whether the session close
    /// continued beyond the opening close.
    pub continued: Option<bool>,
}

/// Aggregate opening-candle continuation statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct OpeningCandleStatsReport {
    pub total_days: usize,
    pub bullish: usize,
    pub bearish: usize,
    pub doji: usize,
    pub bullish_continued: usize,
    pub bearish_continued: usize,
    /// Most-recent-first.
    pub days: Vec<OpeningCandleDayRow>,
}

/// Multi-day opening-candle continuation statistics for the New York
/// 09:30–16:00 ET window, DST-aware, skipping weekends.
///
/// `window_bars` is clamped to `1..=25`. Only weekdays with at least
/// `window_bars` bars inside the session window produce a row. The opening
/// candle spans the first `window_bars` session bars; continuation compares
/// the session close against the opening close. Non-finite bars are ignored
/// and the input need not be pre-sorted.
pub fn compute_opening_candle_stats(
    bars: &[OhlcvBar],
    window_bars: usize,
) -> OpeningCandleStatsReport {
    let n = window_bars.clamp(1, 25);
    let (win_start, win_end) = (9 * 3600 + 1800, 16 * 3600);

    let mut valid: Vec<OhlcvBar> = bars.iter().copied().filter(finite_prices).collect();
    valid.sort_by_key(|b| b.timestamp);

    // Group bars by New York local day, keeping only session-window bars.
    let mut groups: Vec<(i64, Vec<OhlcvBar>)> = Vec::new();
    for b in valid {
        let off = ny_offset(b.timestamp);
        let local = b.timestamp + off;
        let d = local.div_euclid(DAY);
        let t = local - d * DAY;
        if t < win_start || t >= win_end || is_weekend(d) {
            continue;
        }
        match groups.last_mut() {
            Some((gd, gb)) if *gd == d => gb.push(b),
            _ => groups.push((d, vec![b])),
        }
    }

    let mut rows: Vec<OpeningCandleDayRow> = Vec::new();
    for (d, day_bars) in groups {
        if day_bars.len() < n {
            continue;
        }
        let opening_open = day_bars[0].open;
        let opening_close = day_bars[n - 1].close;
        let session_close = day_bars[day_bars.len() - 1].close;
        let direction = if opening_close > opening_open {
            CandleDirection::Bullish
        } else if opening_close < opening_open {
            CandleDirection::Bearish
        } else {
            CandleDirection::Doji
        };
        let continued = match direction {
            CandleDirection::Bullish => Some(session_close > opening_close),
            CandleDirection::Bearish => Some(session_close < opening_close),
            CandleDirection::Doji => None,
        };
        rows.push(OpeningCandleDayRow {
            date_key: d,
            direction,
            opening_open,
            opening_close,
            session_close,
            continued,
        });
    }

    rows.sort_by_key(|r| std::cmp::Reverse(r.date_key));
    let mut report = OpeningCandleStatsReport {
        total_days: rows.len(),
        bullish: 0,
        bearish: 0,
        doji: 0,
        bullish_continued: 0,
        bearish_continued: 0,
        days: rows,
    };
    for r in &report.days {
        match r.direction {
            CandleDirection::Bullish => {
                report.bullish += 1;
                if r.continued == Some(true) {
                    report.bullish_continued += 1;
                }
            }
            CandleDirection::Bearish => {
                report.bearish += 1;
                if r.continued == Some(true) {
                    report.bearish_continued += 1;
                }
            }
            CandleDirection::Doji => report.doji += 1,
        }
    }
    report
}
#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i64, m: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * 3600 + mi * 60
    }
    fn bar(t: i64, o: f64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar { timestamp: t, open: o, high: h, low: l, close: c, volume: 1.0 }
    }

    // 2026-01-05 Mon, 2026-01-06 Tue, 2026-01-09 Fri, 2026-01-12 Mon.
    // 2026-07-06 Mon (EDT).

    // ---- Gap Fill ----

    #[test]
    fn gap_fill_empty_and_single_day() {
        let r = compute_gap_fill_stats(&[]);
        assert_eq!(r.total_days, 0);
        assert!(r.days.is_empty());
        assert_eq!(r.avg_gap_size, 0.0);
        let one_day = vec![bar(ts(2026, 1, 5, 15, 0), 100.0, 105.0, 99.0, 104.0)];
        let r = compute_gap_fill_stats(&one_day);
        assert_eq!(r.total_days, 0);
        assert!(r.days.is_empty());
    }

    #[test]
    fn gap_fill_weekends_skipped() {
        // Fri Jan 9 -> Mon Jan 12 is consecutive; Sat/Sun bars are ignored.
        let bars = vec![
            bar(ts(2026, 1, 9, 15, 0), 99.0, 100.5, 98.0, 100.0),
            bar(ts(2026, 1, 10, 10, 0), 100.0, 101.0, 99.0, 100.5), // Sat
            bar(ts(2026, 1, 11, 10, 0), 100.5, 101.0, 99.0, 100.5), // Sun
            bar(ts(2026, 1, 12, 9, 30), 102.0, 102.5, 101.5, 102.2), // Mon
        ];
        let r = compute_gap_fill_stats(&bars);
        assert_eq!(r.total_days, 1);
        assert_eq!(r.days[0].date_key, days_from_civil(2026, 1, 12));
        assert_eq!(r.days[0].direction, GapDirection::Up);
        assert_eq!(r.days[0].gap_size, 2.0);
        // Weekend day keys must never appear.
        assert!(!r.days.iter().any(|d| is_weekend(d.date_key)));
    }

    #[test]
    fn gap_fill_up_50_75_100_fills() {
        let mon = ts(2026, 1, 5, 15, 0);
        let tue = ts(2026, 1, 6, 9, 30);
        // Gap up 2.0 from close 100: targets 101 / 101.5 / 100.
        // Bar dips to 100.9: fills 50 + 75 but not 100.
        let partial = vec![
            bar(mon, 99.0, 100.5, 98.0, 100.0),
            bar(tue, 102.0, 102.5, 101.6, 102.2),
            bar(tue + 3600, 101.6, 101.7, 100.9, 101.2),
        ];
        let r = compute_gap_fill_stats(&partial);
        assert_eq!(r.gap_up, 1);
        let d = &r.days[0];
        assert!(d.filled_50 && d.filled_75 && !d.filled_100);
        // Full fill: low reaches the prior close.
        let full = vec![
            bar(mon, 99.0, 100.5, 98.0, 100.0),
            bar(tue, 102.0, 102.5, 101.6, 102.2),
            bar(tue + 3600, 101.6, 101.7, 99.8, 100.5),
        ];
        let r = compute_gap_fill_stats(&full);
        let d = &r.days[0];
        assert!(d.filled_50 && d.filled_75 && d.filled_100);
        assert_eq!(r.filled_100, 1);
        assert_eq!(r.avg_gap_size, 2.0);
    }

    #[test]
    fn gap_fill_down_and_flat() {
        let mon = ts(2026, 1, 5, 15, 0);
        let tue = ts(2026, 1, 6, 9, 30);
        // Gap down 2.0 from close 100: fills upward at high >= 99 / 99.5 / 100.
        let bars = vec![
            bar(mon, 101.0, 101.5, 99.5, 100.0),
            bar(tue, 98.0, 98.4, 97.5, 97.8),
            bar(tue + 3600, 97.8, 100.1, 97.7, 99.9),
        ];
        let r = compute_gap_fill_stats(&bars);
        assert_eq!(r.gap_down, 1);
        let d = &r.days[0];
        assert!(d.filled_50 && d.filled_75 && d.filled_100);
        // Flat day: open == prior close, filled_* all false.
        let wed = ts(2026, 1, 7, 9, 30);
        let bars = vec![
            bar(tue, 101.0, 101.5, 99.5, 100.0),
            bar(wed, 100.0, 101.0, 99.5, 100.8),
        ];
        let r = compute_gap_fill_stats(&bars);
        assert_eq!(r.flat, 1);
        let d = &r.days[0];
        assert_eq!(d.gap_size, 0.0);
        assert!(!d.filled_50 && !d.filled_75 && !d.filled_100);
    }

    #[test]
    fn gap_fill_non_finite_skipped_and_unsorted_ok() {
        let mon = ts(2026, 1, 5, 15, 0);
        let tue = ts(2026, 1, 6, 9, 30);
        let bars = vec![
            bar(tue, 102.0, 102.5, 101.5, 102.2), // out of order on purpose
            OhlcvBar { timestamp: mon, open: f64::NAN, high: 1.0, low: 0.5, close: 100.0, volume: 1.0 },
            bar(mon, 99.0, 100.5, 98.0, 100.0),
            OhlcvBar { timestamp: tue + 7200, open: 101.0, high: f64::INFINITY, low: 100.0, close: 100.2, volume: 1.0 },
        ];
        let r = compute_gap_fill_stats(&bars);
        assert_eq!(r.total_days, 1);
        assert_eq!(r.gap_up, 1);
        // All-non-finite input degrades safely.
        let junk = vec![OhlcvBar { timestamp: mon, open: f64::NAN, high: f64::NAN, low: f64::NAN, close: f64::NAN, volume: 0.0 }];
        let r = compute_gap_fill_stats(&junk);
        assert_eq!(r.total_days, 0);
    }

    // ---- Opening Candle ----

    #[test]
    fn opening_candle_empty_and_single_day() {
        let r = compute_opening_candle_stats(&[], 2);
        assert_eq!(r.total_days, 0);
        assert!(r.days.is_empty());
        // One bar only, window 2: day has fewer bars than the window.
        let r = compute_opening_candle_stats(
            &[bar(ts(2026, 1, 5, 14, 30), 10.0, 11.0, 9.0, 10.5)],
            2,
        );
        assert_eq!(r.total_days, 0);
    }

    #[test]
    fn opening_candle_bullish_bearish_doji_continuation() {
        // 2026-01-05 Mon, bars at 14:30/14:35 UTC (EST, 09:30 ET window).
        let d = ts(2026, 1, 5, 14, 30);
        let mk = |open: f64, open_close: f64, session_close: f64| vec![
            bar(d, open, 12.0, 8.0, open_close),
            bar(d + 300, open_close, 12.0, 8.0, open_close),
            bar(d + 3600, session_close, 12.5, 7.5, session_close),
        ];
        let r = compute_opening_candle_stats(&mk(10.0, 12.0, 13.0), 2);
        assert_eq!(r.days[0].direction, CandleDirection::Bullish);
        assert_eq!(r.days[0].continued, Some(true));
        let r = compute_opening_candle_stats(&mk(10.0, 12.0, 11.0), 2);
        assert_eq!(r.days[0].continued, Some(false));
        let r = compute_opening_candle_stats(&mk(10.0, 8.0, 7.0), 2);
        assert_eq!(r.days[0].direction, CandleDirection::Bearish);
        assert_eq!(r.days[0].continued, Some(true));
        let r = compute_opening_candle_stats(&mk(10.0, 8.0, 9.0), 2);
        assert_eq!(r.days[0].continued, Some(false));
        let r = compute_opening_candle_stats(&mk(10.0, 10.0, 11.0), 2);
        assert_eq!(r.days[0].direction, CandleDirection::Doji);
        assert_eq!(r.days[0].continued, None);
    }

    #[test]
    fn opening_candle_dst_aware_ny_window() {
        // January = EST: 09:30 ET is 14:30 UTC; July = EDT: 13:30 UTC.
        let jan = ts(2026, 1, 5, 14, 30);
        let jul = ts(2026, 7, 6, 13, 30);
        let mk = |t: i64| vec![
            bar(t, 10.0, 12.0, 9.0, 11.0),
            bar(t + 300, 11.0, 12.0, 10.0, 11.5),
        ];
        let r = compute_opening_candle_stats(&mk(jan), 2);
        assert_eq!(r.total_days, 1);
        let r = compute_opening_candle_stats(&mk(jul), 2);
        assert_eq!(r.total_days, 1);
        // 13:30 UTC in January is 08:30 ET: outside the window.
        let early = ts(2026, 1, 5, 13, 30);
        let r = compute_opening_candle_stats(&mk(early), 2);
        assert_eq!(r.total_days, 0);
        // 14:30 UTC in July is 10:30 ET: still inside the window.
        let late = ts(2026, 7, 6, 14, 30);
        let r = compute_opening_candle_stats(&mk(late), 2);
        assert_eq!(r.total_days, 1);
    }

    #[test]
    fn opening_candle_weekends_skipped_and_window_clamped() {
        let sat = ts(2026, 1, 10, 14, 30);
        let sun = ts(2026, 1, 11, 14, 30);
        let mon = ts(2026, 1, 12, 14, 30);
        let mk = |t: i64| vec![bar(t, 10.0, 12.0, 9.0, 11.0), bar(t + 300, 11.0, 12.0, 10.0, 11.5)];
        let mut bars = mk(sat);
        bars.extend(mk(sun));
        bars.extend(mk(mon));
        let r = compute_opening_candle_stats(&bars, 2);
        assert_eq!(r.total_days, 1);
        assert_eq!(r.days[0].date_key, days_from_civil(2026, 1, 12));
        // window_bars clamps: 0 -> 1, huge -> 25.
        let one = vec![bar(mon, 10.0, 12.0, 9.0, 11.0)];
        assert_eq!(compute_opening_candle_stats(&one, 0).total_days, 1);
        assert_eq!(compute_opening_candle_stats(&one, usize::MAX).total_days, 0);
    }

    #[test]
    fn opening_candle_non_finite_skipped() {
        let mon = ts(2026, 1, 5, 14, 30);
        let bars = vec![
            OhlcvBar { timestamp: mon, open: f64::NAN, high: 1.0, low: 0.5, close: 10.0, volume: 1.0 },
            bar(mon + 300, 10.0, 12.0, 9.0, 11.0),
            bar(mon + 600, 11.0, 12.0, 10.0, 11.5),
        ];
        // Only two finite bars remain; window 2 still qualifies.
        let r = compute_opening_candle_stats(&bars, 2);
        assert_eq!(r.total_days, 1);
        assert_eq!(r.days[0].opening_open, 10.0);
        // Window 3 fails with only two finite bars.
        assert_eq!(compute_opening_candle_stats(&bars, 3).total_days, 0);
    }
}
