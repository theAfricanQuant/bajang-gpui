//! Session-level references: ET midnight open, weekly open, and classic
//! floor pivots. Pure, std-only; DST handled with pure UTC calendar math
//! using the standard US rule (2nd Sunday of March 02:00 local -> 1st
//! Sunday of November 02:00 local), valid for 2007+. Nothing panics on
//! empty, single-day, or non-finite input.

use crate::indicators::OhlcvBar;

/// Classic floor-trader pivots for one session, computed from a prior
/// day's high / low / close.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionPivots {
    pub pp: f64,
    pub r1: f64,
    pub s1: f64,
    pub r2: f64,
    pub s2: f64,
    pub prior_high: f64,
    pub prior_low: f64,
    pub prior_close: f64,
}

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

/// Days since Unix epoch for a civil date (Howard Hinnant's algorithm,
/// pure integer math, no chrono).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Weekday of a day-since-epoch value, Sunday = 0 .. Saturday = 6.
/// Unix epoch (day 0) was a Thursday.
fn weekday_sun0(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}

/// Day-since-epoch of the `n`th (1-based) Sunday of month `m` in year `y`.
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first_wd = weekday_sun0(days_from_civil(y, m, 1));
    let first_sunday = 1 + ((7 - first_wd) % 7);
    first_sunday + 7 * (n - 1)
}

/// Whether a UTC instant falls inside US DST (2nd Sun Mar 02:00 local to
/// 1st Sun Nov 02:00 local). DST starts 07:00 UTC, ends 06:00 UTC.
fn is_us_dst(ts: i64) -> bool {
    let day = ts.div_euclid(DAY);
    let (y, _, _) = civil_from_days(day);
    let start = days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * HOUR;
    let end = days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * HOUR;
    ts >= start && ts < end
}

fn is_finite_bar(b: &OhlcvBar) -> bool {
    b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
}

/// Index and open of the latest bar whose timestamp is exactly 00:00
/// America/New_York. DST-aware via pure UTC calendar math: 04:00 UTC
/// during EDT, 05:00 UTC during EST. Bars with non-finite prices are
/// ignored; returns `None` on empty input or when no midnight-ET bar
/// exists.
pub fn latest_midnight_open_et(bars: &[OhlcvBar]) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64)> = None;
    for (i, b) in bars.iter().enumerate() {
        if !is_finite_bar(b) {
            continue;
        }
        let day = b.timestamp.div_euclid(DAY);
        let offset = if is_us_dst(b.timestamp) { 4 * HOUR } else { 5 * HOUR };
        if b.timestamp == day * DAY + offset {
            best = Some((i, b.open));
        }
    }
    best
}

/// Index and open of the first bar (earliest timestamp) of the latest
/// ISO week. The week key is the Monday-UTC date that starts the ISO
/// week; a Sunday 22:00/23:00 UTC futures-open bar belongs to the week
/// beginning on the preceding Monday (Sunday closes the ISO week), so
/// this returns the Monday-open bar whenever one exists in that week.
/// Bars with non-finite prices are ignored; `None` on empty input.
pub fn latest_weekly_open(bars: &[OhlcvBar]) -> Option<(usize, f64)> {
    let mut best_week: Option<i64> = None;
    for b in bars {
        if !is_finite_bar(b) {
            continue;
        }
        let day = b.timestamp.div_euclid(DAY);
        let days_since_monday = (weekday_sun0(day) + 6) % 7;
        let week_start = day - days_since_monday;
        if best_week.is_none_or(|w| week_start > w) {
            best_week = Some(week_start);
        }
    }
    let week = best_week?;
    let mut best: Option<(usize, i64, f64)> = None; // (index, ts, open)
    for (i, b) in bars.iter().enumerate() {
        if !is_finite_bar(b) {
            continue;
        }
        let day = b.timestamp.div_euclid(DAY);
        let days_since_monday = (weekday_sun0(day) + 6) % 7;
        if day - days_since_monday == week {
            match best {
                None => best = Some((i, b.timestamp, b.open)),
                Some((_, ts, _)) if b.timestamp < ts => best = Some((i, b.timestamp, b.open)),
                Some(cur) => best = Some(cur),
            }
        }
    }
    best.map(|(i, _, open)| (i, open))
}

/// Classic floor pivots computed strictly from the prior completed UTC
/// day's high / low / close, relative to the latest bar's UTC day. The
/// prior day is the most recent UTC day that has bars and is strictly
/// earlier than the latest bar's day. Bars with non-finite prices are
/// ignored; `None` on empty input or when no earlier day exists.
pub fn prior_day_pivots(bars: &[OhlcvBar]) -> Option<SessionPivots> {
    let valid: Vec<OhlcvBar> = bars.iter().copied().filter(is_finite_bar).collect();
    if valid.is_empty() {
        return None;
    }
    let latest_day = valid.iter().map(|b| b.timestamp.div_euclid(DAY)).max().unwrap();

    let mut prior: Vec<OhlcvBar> = Vec::new();
    for b in &valid {
        if b.timestamp.div_euclid(DAY) < latest_day {
            prior.push(*b);
        }
    }
    if prior.is_empty() {
        return None;
    }
    // Pivots need the prior day's extremes; take the most recent prior day.
    let prior_day = prior.iter().map(|b| b.timestamp.div_euclid(DAY)).max().unwrap();
    let day_bars: Vec<OhlcvBar> = prior.into_iter().filter(|b| b.timestamp.div_euclid(DAY) == prior_day).collect();

    let prior_high = day_bars.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
    let prior_low = day_bars.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    let prior_close = day_bars.iter().max_by_key(|b| b.timestamp)?.close;

    let pp = (prior_high + prior_low + prior_close) / 3.0;
    let range = prior_high - prior_low;
    Some(SessionPivots {
        pp,
        r1: 2.0 * pp - prior_low,
        s1: 2.0 * pp - prior_high,
        r2: pp + range,
        s2: pp - range,
        prior_high,
        prior_low,
        prior_close,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indicators::OhlcvBar;

    fn bar(ts: i64, o: f64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar { timestamp: ts, open: o, high: h, low: l, close: c, volume: 100.0 }
    }

    fn utc(y: i64, m: i64, d: i64, h: i64, min: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * HOUR + min * 60
    }

    #[test]
    fn midnight_open_winter_dec_2026_is_0500_utc() {
        let ts = utc(2026, 12, 15, 5, 0); // EST: midnight ET = 05:00 UTC
        let bars = vec![
            bar(ts - 3600, 99.0, 99.5, 98.0, 99.2),
            bar(ts, 100.0, 101.0, 99.5, 100.8),
        ];
        assert_eq!(latest_midnight_open_et(&bars), Some((1, 100.0)));
    }

    #[test]
    fn midnight_open_summer_jul_2026_is_0400_utc() {
        let ts = utc(2026, 7, 15, 4, 0); // EDT: midnight ET = 04:00 UTC
        let bars = vec![bar(ts, 100.0, 101.0, 99.5, 100.8)];
        assert_eq!(latest_midnight_open_et(&bars), Some((0, 100.0)));
        // 05:00 UTC in July is 01:00 ET, not midnight.
        let bars2 = vec![bar(utc(2026, 7, 15, 5, 0), 100.0, 101.0, 99.5, 100.8)];
        assert_eq!(latest_midnight_open_et(&bars2), None);
    }

    #[test]
    fn midnight_open_dst_boundaries_2026() {
        // Mar 8 2026 (2nd Sunday): spring forward at 02:00 local.
        // Midnight that day was EST -> 05:00 UTC.
        let mar8_midnight = utc(2026, 3, 8, 5, 0);
        assert_eq!(latest_midnight_open_et(&[bar(mar8_midnight, 50.0, 51.0, 49.0, 50.5)]), Some((0, 50.0)));
        // Mar 7 (Saturday) midnight was still EST -> 05:00 UTC.
        let mar7 = utc(2026, 3, 7, 5, 0);
        assert_eq!(latest_midnight_open_et(&[bar(mar7, 50.0, 51.0, 49.0, 50.5)]), Some((0, 50.0)));
        // Mar 9 (Monday): now EDT -> 04:00 UTC.
        let mar9 = utc(2026, 3, 9, 4, 0);
        assert_eq!(latest_midnight_open_et(&[bar(mar9, 50.0, 51.0, 49.0, 50.5)]), Some((0, 50.0)));
        // Nov 1 2026 (1st Sunday): fall back at 02:00 local; at midnight the
        // clock was still EDT -> 04:00 UTC.
        let nov1 = utc(2026, 11, 1, 4, 0);
        assert_eq!(latest_midnight_open_et(&[bar(nov1, 50.0, 51.0, 49.0, 50.5)]), Some((0, 50.0)));
        // Oct 31 (Saturday) midnight was EDT -> 04:00 UTC.
        let oct31 = utc(2026, 10, 31, 4, 0);
        assert_eq!(latest_midnight_open_et(&[bar(oct31, 50.0, 51.0, 49.0, 50.5)]), Some((0, 50.0)));
    }

    #[test]
    fn midnight_open_empty_is_none() {
        assert_eq!(latest_midnight_open_et(&[]), None);
    }

    #[test]
    fn weekly_open_across_week_transition() {
        // Jan 1 2026 is Thursday; week of Mon Dec 29 2025, then Mon Jan 5 2026.
        let fri = utc(2026, 1, 2, 21, 0); // Friday of prior week
        let sun_open = utc(2026, 1, 4, 22, 0); // futures Sunday open, belongs to week starting Mon Dec 29
        let mon = utc(2026, 1, 5, 0, 0); // Monday of latest week
        let bars = vec![
            bar(fri, 90.0, 91.0, 89.0, 90.5),
            bar(sun_open, 91.0, 91.5, 90.0, 91.2),
            bar(mon, 91.2, 92.0, 90.8, 91.8),
        ];
        // Latest ISO week starts Mon Jan 5; first (and only) bar of that week is the Monday bar.
        assert_eq!(latest_weekly_open(&bars), Some((2, 91.2)));
        // Fri Jan 2 and Sun Jan 4 share the week starting Mon Dec 29 2025
        // (Sunday closes the ISO week), so with only those bars the Friday
        // bar is the first of the latest week.
        let bars2 = vec![bar(fri, 90.0, 91.0, 89.0, 90.5), bar(sun_open, 91.0, 91.5, 90.0, 91.2)];
        assert_eq!(latest_weekly_open(&bars2), Some((0, 90.0)));
        // With only the Sunday futures-open bar, it is the first bar of its week.
        let bars3 = vec![bar(sun_open, 91.0, 91.5, 90.0, 91.2)];
        assert_eq!(latest_weekly_open(&bars3), Some((0, 91.0)));
    }

    #[test]
    fn weekly_open_empty_is_none() {
        assert_eq!(latest_weekly_open(&[]), None);
    }

    #[test]
    fn prior_day_pivots_exact_arithmetic() {
        // Prior day: H=110, L=90, C=100 -> pp=100, r1=110, s1=90, r2=120, s2=80.
        let day0 = utc(2026, 6, 10, 0, 0);
        let bars = vec![
            bar(day0 + 9 * 3600, 95.0, 110.0, 94.0, 98.0),
            bar(day0 + 15 * 3600, 98.0, 105.0, 90.0, 100.0),
            // Latest day bars must not influence the pivots.
            bar(day0 + DAY + 9 * 3600, 100.0, 130.0, 80.0, 125.0),
        ];
        let p = prior_day_pivots(&bars).unwrap();
        assert_eq!(p.pp, 100.0);
        assert_eq!(p.r1, 110.0);
        assert_eq!(p.s1, 90.0);
        assert_eq!(p.r2, 120.0);
        assert_eq!(p.s2, 80.0);
        assert_eq!(p.prior_high, 110.0);
        assert_eq!(p.prior_low, 90.0);
        assert_eq!(p.prior_close, 100.0);
    }

    #[test]
    fn prior_day_pivots_empty_and_single_day_are_none() {
        assert_eq!(prior_day_pivots(&[]), None);
        let single = utc(2026, 6, 10, 15, 0);
        let bars = vec![bar(single, 95.0, 110.0, 90.0, 100.0)];
        assert_eq!(prior_day_pivots(&bars), None);
    }
}
