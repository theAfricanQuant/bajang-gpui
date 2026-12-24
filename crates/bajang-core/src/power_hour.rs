//! Power Hour Breakout study over UTC-timestamped bars.
//!
//! Pure, std-only. For each trading day (weekends skipped) the study takes
//! the `09:30–15:00 ET` pre-Power-Hour reference range as its high/low, then
//! watches the `15:00–16:00 ET` Power Hour for closes beyond those levels:
//! a close above `ref_high` breaks high, a close below `ref_low` breaks low,
//! and wick-only pokes never count (matching the close-based break rules of
//! Slice 7b/17a!).
//!
//! New York Eastern Time is derived from a pure UTC calendar: EDT (UTC-4)
//! runs from the second Sunday of March 07:00 UTC to the first Sunday of
//! November 06:00 UTC; everywhere else is EST (UTC-5). So the Power Hour is
//! `19:00–20:00 UTC` in EDT and `20:00–21:00 UTC` in EST. Because every
//! window here starts at 13:30 UTC or later, the UTC day and the ET trading
//! day always coincide, and `date_key` is the plain UTC day key
//! (`timestamp.div_euclid(86400)`), like [`crate::gap_fill`].
//!
//! Nothing here panics on empty, short, unsorted, or non-finite input.

use crate::gap_fill::StudyStatus;
use crate::indicators::OhlcvBar;

/// Seconds in a UTC day.
const DAY: i64 = 86_400;
/// 09:30 ET, start of the pre-Power-Hour reference range (seconds of day).
const REF_START: i64 = 9 * 3600 + 30 * 60;
/// 15:00 ET, end of the reference range / start of Power Hour.
const REF_END: i64 = 15 * 3600;
/// 16:00 ET, end of the Power Hour window.
const PH_END: i64 = 16 * 3600;
/// 15:55 ET, earliest local time of a bar that counts as the session close.
const PH_CLOSE_BAR: i64 = 15 * 3600 + 55 * 60;

/// Outcome of the Power Hour for one day, based on closes only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerHourOutcome {
    /// No Power Hour close left the reference range.
    NoBreak,
    /// At least one Power Hour close was above `ref_high`.
    BrokeHigh,
    /// At least one Power Hour close was below `ref_low`.
    BrokeLow,
    /// Power Hour closes broke both `ref_high` and `ref_low`.
    BrokeBoth,
}

/// A computed Power Hour Breakout study for one trading day.
///
/// `ref_high`/`ref_low` are the extremes (highs/lows) of the bars inside the
/// `09:30–15:00 ET` reference range. `ph_high`/`ph_low` are the extremes of
/// the bars inside the `15:00–16:00 ET` Power Hour window; they are `NaN`
/// when the day has no Power Hour bars yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerHourDay {
    /// UTC day key (`timestamp.div_euclid(86400)`) of the trading day.
    pub date_key: i64,
    pub ref_high: f64,
    pub ref_low: f64,
    pub ph_high: f64,
    pub ph_low: f64,
    pub outcome: PowerHourOutcome,
    pub status: StudyStatus,
}

/// Aggregate counts over all computed days. The outcome buckets are
/// exclusive: `broke_high` counts days that broke only the high, etc., so
/// `total_days == broke_high + broke_low + broke_both + no_break`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerHourSummary {
    pub total_days: usize,
    pub broke_high: usize,
    pub broke_low: usize,
    pub broke_both: usize,
    pub no_break: usize,
}

impl PowerHourSummary {
    fn empty() -> Self {
        Self {
            total_days: 0,
            broke_high: 0,
            broke_low: 0,
            broke_both: 0,
            no_break: 0,
        }
    }
}

/// Days since the Unix epoch for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Inverse of [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Day-of-month of the `n`th Sunday (1-based) of `y`-`m` in that month.
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = 1 + (7 - (days_from_civil(y, m, 1) + 4).rem_euclid(7)) % 7;
    first + 7 * (n - 1)
}

/// True when `ts` (UTC seconds) falls inside US Eastern Daylight Time:
/// second Sunday of March 07:00 UTC through first Sunday of November
/// 06:00 UTC.
fn is_edt(ts: i64) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    let start = days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600;
    let end = days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600;
    ts >= start && ts < end
}

/// Eastern time offset from UTC in seconds for the instant `ts`.
fn et_offset(ts: i64) -> i64 {
    if is_edt(ts) {
        -4 * 3600
    } else {
        -5 * 3600
    }
}

/// Local ET seconds-of-day for the instant `ts`.
fn et_secs_of_day(ts: i64) -> i64 {
    let local = ts + et_offset(ts);
    local - local.div_euclid(DAY) * DAY
}

fn is_usable(b: &OhlcvBar) -> bool {
    b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
}

/// Compute the Power Hour Breakout study for every trading day present.
///
/// Bars with any non-finite price field are ignored, as are Saturday and
/// Sunday bars. A day only appears when it has at least one usable bar
/// inside the `09:30–15:00 ET` reference range. Days without Power Hour
/// bars are reported as [`StudyStatus::Forming`] with
/// [`PowerHourOutcome::NoBreak`]; days with Power Hour closes are
/// [`StudyStatus::Completed`] when both sides broke or a bar timestamped
/// at/after 15:55 ET exists, otherwise [`StudyStatus::InPlay`].
///
/// Returns the days sorted most-recent-first, plus their summary.
pub fn compute_power_hour(bars: &[OhlcvBar]) -> (Vec<PowerHourDay>, PowerHourSummary) {
    let mut rows: Vec<OhlcvBar> = bars.iter().copied().filter(is_usable).collect();
    rows.sort_by_key(|b| b.timestamp);

    let mut days = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let key = rows[i].timestamp.div_euclid(DAY);
        // Skip weekends explicitly (0=Sun .. 6=Sat).
        let weekday = (key + 4).rem_euclid(7);
        if weekday == 0 || weekday == 6 {
            while i < rows.len() && rows[i].timestamp.div_euclid(DAY) == key {
                i += 1;
            }
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && rows[j].timestamp.div_euclid(DAY) == key {
            j += 1;
        }

        let mut ref_high = f64::NEG_INFINITY;
        let mut ref_low = f64::INFINITY;
        let mut has_ref = false;
        let mut ph_high = f64::NEG_INFINITY;
        let mut ph_low = f64::INFINITY;
        let mut has_ph = false;
        let mut broke_high = false;
        let mut broke_low = false;
        let mut close_bar = false;
        for &b in &rows[i..j] {
            let sec = et_secs_of_day(b.timestamp);
            if (REF_START..REF_END).contains(&sec) {
                has_ref = true;
                ref_high = ref_high.max(b.high);
                ref_low = ref_low.min(b.low);
            } else if (REF_END..PH_END).contains(&sec) {
                has_ph = true;
                ph_high = ph_high.max(b.high);
                ph_low = ph_low.min(b.low);
                if b.close > ref_high {
                    broke_high = true;
                }
                if b.close < ref_low {
                    broke_low = true;
                }
                if sec >= PH_CLOSE_BAR {
                    close_bar = true;
                }
            }
        }

        if has_ref {
            let outcome = match (broke_high, broke_low) {
                (true, true) => PowerHourOutcome::BrokeBoth,
                (true, false) => PowerHourOutcome::BrokeHigh,
                (false, true) => PowerHourOutcome::BrokeLow,
                (false, false) => PowerHourOutcome::NoBreak,
            };
            let status = if !has_ph {
                StudyStatus::Forming
            } else if outcome == PowerHourOutcome::BrokeBoth || close_bar {
                StudyStatus::Completed
            } else {
                StudyStatus::InPlay
            };
            days.push(PowerHourDay {
                date_key: key,
                ref_high,
                ref_low,
                ph_high: if has_ph { ph_high } else { f64::NAN },
                ph_low: if has_ph { ph_low } else { f64::NAN },
                outcome,
                status,
            });
        }
        i = j;
    }

    days.sort_by_key(|d| std::cmp::Reverse(d.date_key));
    let mut summary = PowerHourSummary::empty();
    for d in &days {
        summary.total_days += 1;
        match d.outcome {
            PowerHourOutcome::NoBreak => summary.no_break += 1,
            PowerHourOutcome::BrokeHigh => summary.broke_high += 1,
            PowerHourOutcome::BrokeLow => summary.broke_low += 1,
            PowerHourOutcome::BrokeBoth => summary.broke_both += 1,
        }
    }
    (days, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i64, m: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * 3600 + mi * 60
    }

    fn b(t: i64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 0.0,
        }
    }

    /// Monday 2026-03-09 is EDT: reference range is 13:30–19:00 UTC,
    /// Power Hour is 19:00–20:00 UTC.
    fn edt_ref() -> OhlcvBar {
        b(ts(2026, 3, 9, 13, 30), 11.0, 9.0, 10.0)
    }

    /// Tuesday 2026-12-15 is EST: reference range is 14:30–20:00 UTC,
    /// Power Hour is 20:00–21:00 UTC.
    fn est_ref() -> OhlcvBar {
        b(ts(2026, 12, 15, 14, 30), 11.0, 9.0, 10.0)
    }

    #[test]
    fn empty_input_gives_empty_days_and_zero_summary() {
        let (days, summary) = compute_power_hour(&[]);
        assert!(days.is_empty());
        assert_eq!(
            summary,
            PowerHourSummary {
                total_days: 0,
                broke_high: 0,
                broke_low: 0,
                broke_both: 0,
                no_break: 0,
            }
        );
    }

    #[test]
    fn non_finite_bars_are_skipped() {
        let mut bars = vec![
            edt_ref(),
            OhlcvBar {
                timestamp: ts(2026, 3, 9, 14, 0),
                open: f64::NAN,
                high: 12.0,
                low: 8.0,
                close: 10.0,
                volume: 0.0,
            },
            b(ts(2026, 3, 9, 19, 0), 10.5, 9.5, 10.5),
        ];
        // A NaN-close bar inside the Power Hour must not count either.
        bars.push(OhlcvBar {
            timestamp: ts(2026, 3, 9, 19, 30),
            open: 10.0,
            high: 20.0,
            low: 0.0,
            close: f64::INFINITY,
            volume: 0.0,
        });
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].ref_high, 11.0);
        assert_eq!(days[0].ref_low, 9.0);
        assert_eq!(days[0].ph_high, 10.5);
        assert_eq!(days[0].ph_low, 9.5);
        assert_eq!(days[0].outcome, PowerHourOutcome::NoBreak);
        assert_eq!(summary.total_days, 1);
        assert_eq!(summary.no_break, 1);

        // A day whose only bars are non-finite produces nothing at all.
        let only_nan = vec![OhlcvBar {
            timestamp: ts(2026, 3, 9, 15, 0),
            open: f64::NAN,
            high: 1.0,
            low: 1.0,
            close: 1.0,
            volume: 0.0,
        }];
        let (days, summary) = compute_power_hour(&only_nan);
        assert!(days.is_empty());
        assert_eq!(summary.total_days, 0);
    }

    #[test]
    fn wick_only_poke_does_not_break_close_does() {
        // ref_high = 11, ref_low = 9. PH bar pokes to 12/8 with a close
        // inside: no break.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 12.0, 8.0, 10.5),
            b(ts(2026, 3, 9, 19, 5), 11.5, 8.5, 9.5),
        ];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].outcome, PowerHourOutcome::NoBreak);

        // Close above ref_high (11.01 > 11) breaks high even though the
        // wick stayed at 11.2.
        let bars = vec![edt_ref(), b(ts(2026, 3, 9, 19, 0), 11.2, 9.5, 11.01)];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeHigh);

        // Close below ref_low (8.99 < 9) breaks low.
        let bars = vec![edt_ref(), b(ts(2026, 3, 9, 19, 0), 10.5, 8.99, 8.99)];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeLow);
    }

    #[test]
    fn outcomes_broke_high_low_both_and_nobreak() {
        // BrokeHigh only.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 11.5, 9.5, 11.2),
            b(ts(2026, 3, 9, 19, 55), 11.6, 9.6, 11.4),
        ];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeHigh);
        assert_eq!(days[0].status, StudyStatus::Completed);
        assert_eq!((summary.broke_high, summary.no_break), (1, 0));

        // BrokeLow only.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 10.5, 8.8, 8.9),
            b(ts(2026, 3, 9, 19, 55), 10.4, 8.7, 8.8),
        ];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeLow);
        assert_eq!(days[0].status, StudyStatus::Completed);
        assert_eq!((summary.broke_low, summary.no_break), (1, 0));

        // BrokeBoth: first close above ref_high, later close below ref_low.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 11.5, 9.5, 11.2),
            b(ts(2026, 3, 9, 19, 30), 10.0, 8.5, 8.9),
        ];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeBoth);
        assert_eq!(days[0].status, StudyStatus::Completed);
        assert_eq!(summary.broke_both, 1);

        // NoBreak with PH bars present but no 15:55+ bar yet -> InPlay.
        let bars = vec![edt_ref(), b(ts(2026, 3, 9, 19, 0), 10.8, 9.2, 10.0)];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days[0].outcome, PowerHourOutcome::NoBreak);
        assert_eq!(days[0].status, StudyStatus::InPlay);
        assert_eq!(summary.no_break, 1);
    }

    #[test]
    fn forming_when_power_hour_bars_missing() {
        // Reference bars only: the day is Forming/NoBreak with NaN PH levels.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 14, 0), 11.5, 9.5, 10.5),
            b(ts(2026, 3, 9, 18, 45), 11.2, 9.2, 10.2),
        ];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        let d = &days[0];
        assert_eq!(d.status, StudyStatus::Forming);
        assert_eq!(d.outcome, PowerHourOutcome::NoBreak);
        assert!(d.ph_high.is_nan() && d.ph_low.is_nan());
        assert_eq!(d.ref_high, 11.5);
        assert_eq!(d.ref_low, 9.0);
        assert_eq!(summary.total_days, 1);
        assert_eq!(summary.no_break, 1);
    }

    #[test]
    fn completed_when_close_bar_present_without_double_break() {
        // A 15:55 ET bar (19:55 UTC on an EDT day) completes the day even
        // though neither side broke.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 10.8, 9.2, 10.0),
            b(ts(2026, 3, 9, 19, 55), 10.9, 9.3, 10.1),
        ];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days[0].status, StudyStatus::Completed);
        assert_eq!(days[0].outcome, PowerHourOutcome::NoBreak);

        // A bar before 15:55 ET leaves the day InPlay.
        let bars = vec![edt_ref(), b(ts(2026, 3, 9, 19, 50), 10.8, 9.2, 10.0)];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days[0].status, StudyStatus::InPlay);
    }

    #[test]
    fn dst_boundaries_2026() {
        // 2026-03-09 (Monday) is EDT: Power Hour is 19:00–20:00 UTC.
        // A 19:00 UTC close above ref_high breaks; a 20:00 UTC bar (16:00
        // ET) is outside the Power Hour and must be ignored.
        let bars = vec![
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 10.5, 9.5, 11.5),
            b(ts(2026, 3, 9, 20, 0), 9.0, 7.0, 7.5),
        ];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date_key, days_from_civil(2026, 3, 9));
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeHigh);
        assert_eq!(days[0].ph_high, 10.5);

        // Same wall-clock 15:00 ET instant on an EST day is 20:00 UTC.
        // 2026-12-15 (Tuesday) is EST: Power Hour is 20:00–21:00 UTC.
        let bars = vec![
            est_ref(),
            b(ts(2026, 12, 15, 20, 0), 10.5, 9.5, 11.5),
            b(ts(2026, 12, 15, 21, 0), 9.0, 7.0, 7.5),
        ];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date_key, days_from_civil(2026, 12, 15));
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeHigh);
        assert_eq!(days[0].ph_high, 10.5);

        // On 2026-12-15 (EST) a 19:00 UTC bar is 14:00 ET: reference range,
        // not Power Hour. Its high widens ref_high so the 20:00 UTC close
        // of 11.5 no longer breaks.
        let bars = vec![
            est_ref(),
            b(ts(2026, 12, 15, 19, 0), 12.0, 9.0, 11.0),
            b(ts(2026, 12, 15, 20, 0), 11.4, 9.5, 11.5),
        ];
        let (days, _) = compute_power_hour(&bars);
        assert_eq!(days[0].ref_high, 12.0);
        assert_eq!(days[0].outcome, PowerHourOutcome::NoBreak);
    }

    #[test]
    fn weekends_are_skipped() {
        // 2026-03-07 is Saturday and 2026-03-08 (DST start) is Sunday:
        // full reference + Power Hour sessions there must produce nothing.
        let bars = vec![
            b(ts(2026, 3, 7, 13, 30), 11.0, 9.0, 10.0),
            b(ts(2026, 3, 7, 19, 0), 10.5, 9.5, 11.5),
            b(ts(2026, 3, 8, 13, 30), 11.0, 9.0, 10.0),
            b(ts(2026, 3, 8, 19, 0), 10.5, 9.5, 11.5),
            edt_ref(),
            b(ts(2026, 3, 9, 19, 0), 10.5, 9.5, 11.5),
        ];
        let (days, summary) = compute_power_hour(&bars);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date_key, days_from_civil(2026, 3, 9));
        assert_eq!(summary.total_days, 1);
    }

    #[test]
    fn unsorted_input_and_most_recent_first_order() {
        let mut bars = vec![
            b(ts(2026, 3, 11, 13, 30), 11.0, 9.0, 10.0),
            b(ts(2026, 3, 11, 19, 0), 10.5, 9.5, 11.5),
            edt_ref(),
            b(ts(2026, 3, 10, 19, 0), 10.5, 9.5, 8.5),
            b(ts(2026, 3, 10, 13, 30), 11.0, 9.0, 10.0),
        ];
        bars.reverse();
        let (days, summary) = compute_power_hour(&bars);
        // edt_ref() adds a third (Mar 9) day, which has no Power Hour bars.
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].date_key, days_from_civil(2026, 3, 11));
        assert_eq!(days[1].date_key, days_from_civil(2026, 3, 10));
        assert_eq!(days[2].date_key, days_from_civil(2026, 3, 9));
        assert_eq!(days[0].outcome, PowerHourOutcome::BrokeHigh);
        assert_eq!(days[1].outcome, PowerHourOutcome::BrokeLow);
        assert_eq!(days[2].outcome, PowerHourOutcome::NoBreak);
        assert_eq!(summary.total_days, 3);
    }

    #[test]
    fn single_bar_and_short_input_do_not_panic() {
        let (days, summary) = compute_power_hour(&[b(ts(2026, 3, 9, 13, 30), 1.0, 1.0, 1.0)]);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].status, StudyStatus::Forming);
        assert_eq!(summary.total_days, 1);

        let (days, _) = compute_power_hour(&[b(ts(2026, 3, 9, 19, 0), 1.0, 1.0, 1.0)]);
        assert!(days.is_empty());
    }
}
