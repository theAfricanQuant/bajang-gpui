//! Pure multi-year initial balance statistics over UTC-timestamped bars.
use crate::indicators::OhlcvBar;
const DAY: i64 = 86_400;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbSession {
    London,
    NewYork,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbOutcome {
    NoBreak,
    SingleUp,
    SingleDown,
    DoubleBreak,
}
#[derive(Debug, Clone, PartialEq)]
pub struct IbDayRow {
    pub date_key: i64,
    pub weekday: Weekday,
    pub ib_high: f64,
    pub ib_low: f64,
    pub ib_range: f64,
    pub outcome: IbOutcome,
    pub ext_05x: bool,
    pub ext_10x: bool,
    pub ext_15x: bool,
    pub ext_20x: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct IbStatsReport {
    pub total_days: usize,
    pub single_up: usize,
    pub single_down: usize,
    pub double_break: usize,
    pub no_break: usize,
    pub ext_05x_hits: usize,
    pub ext_10x_hits: usize,
    pub ext_15x_hits: usize,
    pub ext_20x_hits: usize,
    pub avg_ib_range: f64,
    pub days: Vec<IbDayRow>,
}
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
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
fn wd(day: i64) -> Option<Weekday> {
    match (day + 4).rem_euclid(7) {
        1 => Some(Weekday::Mon),
        2 => Some(Weekday::Tue),
        3 => Some(Weekday::Wed),
        4 => Some(Weekday::Thu),
        5 => Some(Weekday::Fri),
        _ => None,
    }
}
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = 1 + (7 - (days_from_civil(y, m, 1) + 4).rem_euclid(7)) % 7;
    first + 7 * (n - 1)
}
fn last_sunday(y: i64, m: i64) -> i64 {
    let next = if m == 12 {
        days_from_civil(y + 1, 1, 1)
    } else {
        days_from_civil(y, m + 1, 1)
    };
    let day = next - 1;
    day - (day + 4).rem_euclid(7)
}
fn dst(ts: i64, uk: bool) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    if uk {
        ts >= last_sunday(y, 3) * DAY + 3600 && ts < last_sunday(y, 10) * DAY + 3600
    } else {
        ts >= days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600
            && ts < days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600
    }
}
fn local_day(ts: i64, s: IbSession) -> (i64, i64, i64) {
    let off = match s {
        IbSession::London => {
            if dst(ts, true) {
                3600
            } else {
                0
            }
        }
        IbSession::NewYork => {
            if dst(ts, false) {
                -4 * 3600
            } else {
                -5 * 3600
            }
        }
    };
    let d = (ts + off).div_euclid(DAY);
    (d, ts + off - d * DAY, off)
}
impl IbStatsReport {
    fn empty() -> Self {
        Self {
            total_days: 0,
            single_up: 0,
            single_down: 0,
            double_break: 0,
            no_break: 0,
            ext_05x_hits: 0,
            ext_10x_hits: 0,
            ext_15x_hits: 0,
            ext_20x_hits: 0,
            avg_ib_range: 0.0,
            days: Vec::new(),
        }
    }
}
pub fn compute_ib_stats(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekday: Option<Weekday>,
) -> IbStatsReport {
    let mut rows = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|b| b.timestamp);
    let n = ib_bars.clamp(1, 25);
    let (start, end) = match session {
        IbSession::London => (8 * 3600, 16 * 3600 + 1800),
        IbSession::NewYork => (9 * 3600 + 1800, 16 * 3600),
    };
    let mut days = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let (d, t, _) = local_day(rows[i].timestamp, session);
        if t < start || t >= end {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && local_day(rows[j].timestamp, session).0 == d {
            j += 1
        }
        let selected = &rows[i..j];
        let ib = selected
            .iter()
            .filter(|b| {
                let t = local_day(b.timestamp, session).1;
                t >= start && t < end
            })
            .take(n)
            .copied()
            .collect::<Vec<_>>();
        if ib.len() == n {
            let hi = ib.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
            let lo = ib.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
            let range = hi - lo;
            if range.is_finite() && range > 0.0 {
                let post = selected
                    .iter()
                    .filter(|b| {
                        let t = local_day(b.timestamp, session).1;
                        t > local_day(ib[n - 1].timestamp, session).1 && t < end
                    })
                    .collect::<Vec<_>>();
                let up = post.iter().any(|b| b.close > hi);
                let down = post.iter().any(|b| b.close < lo);
                let outcome = match (up, down) {
                    (false, false) => IbOutcome::NoBreak,
                    (true, false) => IbOutcome::SingleUp,
                    (false, true) => IbOutcome::SingleDown,
                    _ => IbOutcome::DoubleBreak,
                };
                let ext = |k: f64| {
                    post.iter()
                        .any(|b| b.high >= hi + k * range || b.low <= lo - k * range)
                };
                if let Some(day_weekday) = wd(d) {
                    if weekday.map_or(true, |w| w == day_weekday) {
                        days.push(IbDayRow {
                            date_key: d,
                            weekday: day_weekday,
                            ib_high: hi,
                            ib_low: lo,
                            ib_range: range,
                            outcome,
                            ext_05x: ext(0.5),
                            ext_10x: ext(1.),
                            ext_15x: ext(1.5),
                            ext_20x: ext(2.),
                        });
                    }
                }
            }
        }
        i = j;
    }
    days.sort_by_key(|r| std::cmp::Reverse(r.date_key));
    let mut out = IbStatsReport::empty();
    out.total_days = days.len();
    for r in &days {
        match r.outcome {
            IbOutcome::NoBreak => out.no_break += 1,
            IbOutcome::SingleUp => out.single_up += 1,
            IbOutcome::SingleDown => out.single_down += 1,
            IbOutcome::DoubleBreak => out.double_break += 1,
        }
        out.ext_05x_hits += r.ext_05x as usize;
        out.ext_10x_hits += r.ext_10x as usize;
        out.ext_15x_hits += r.ext_15x as usize;
        out.ext_20x_hits += r.ext_20x as usize;
        out.avg_ib_range += r.ib_range;
    }
    if out.total_days > 0 {
        out.avg_ib_range /= out.total_days as f64
    }
    out.days = days;
    out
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
            volume: 0.,
        }
    }
    fn day(after: &[(i64, f64, f64, f64)]) -> Vec<OhlcvBar> {
        let mut v = vec![
            b(ts(2026, 1, 5, 14, 30), 11., 9., 10.),
            b(ts(2026, 1, 5, 14, 35), 11., 9., 10.),
        ];
        for &(m, h, l, c) in after {
            v.push(b(ts(2026, 1, 5, 14, m), h, l, c));
        }
        v
    }
    #[test]
    fn empty() {
        let r = compute_ib_stats(&[], IbSession::NewYork, 2, None);
        assert_eq!(r.total_days, 0);
        assert!(r.days.is_empty());
        assert_eq!(r.avg_ib_range, 0.);
    }
    #[test]
    fn outcomes_and_wicks() {
        let r = compute_ib_stats(&day(&[(40, 12., 8., 10.)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::NoBreak);
        let r = compute_ib_stats(&day(&[(40, 11.1, 9.5, 11.01)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::SingleUp);
        let r = compute_ib_stats(&day(&[(40, 10.5, 8.9, 8.99)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::SingleDown);
        let r = compute_ib_stats(
            &day(&[(40, 11.1, 9., 11.1), (45, 10., 8.9, 8.9)]),
            IbSession::NewYork,
            2,
            None,
        );
        assert_eq!(r.days[0].outcome, IbOutcome::DoubleBreak);
    }
    #[test]
    fn extensions() {
        let r = compute_ib_stats(
            &day(&[
                (40, 12.1, 9., 12.1),
                (45, 13., 9., 13.),
                (50, 14., 9., 14.),
                (55, 15., 9., 15.),
            ]),
            IbSession::NewYork,
            2,
            None,
        );
        let d = &r.days[0];
        assert!(d.ext_05x && d.ext_10x && d.ext_15x && d.ext_20x);
        assert_eq!(
            (
                r.ext_05x_hits,
                r.ext_10x_hits,
                r.ext_15x_hits,
                r.ext_20x_hits
            ),
            (1, 1, 1, 1)
        );
    }
    #[test]
    fn weekday_filter() {
        let mon = compute_ib_stats(&day(&[]), IbSession::NewYork, 2, Some(Weekday::Mon));
        assert_eq!(mon.total_days, 1);
        assert_eq!(
            compute_ib_stats(&day(&[]), IbSession::NewYork, 2, Some(Weekday::Tue)).total_days,
            0
        );
    }
    #[test]
    fn saturday_and_sunday_are_skipped() {
        let mut bars = Vec::new();
        for (day, hour) in [(10, 14), (11, 14)] {
            // 2026-01-10 Saturday, Jan 11 Sunday
            let start = ts(2026, 1, day, hour, 30);
            bars.extend([b(start, 11., 9., 10.), b(start + 300, 11., 9., 10.)]);
        }
        assert_eq!(
            compute_ib_stats(&bars, IbSession::NewYork, 2, None).total_days,
            0
        );
    }
    #[test]
    fn dst_session_starts() {
        for (session, month, hour) in [
            (IbSession::NewYork, 1, 14),
            (IbSession::NewYork, 7, 13),
            (IbSession::London, 1, 8),
            (IbSession::London, 7, 7),
        ] {
            let date = ts(
                2026,
                month,
                if month == 7 { 6 } else { 5 },
                hour,
                if session == IbSession::NewYork { 30 } else { 0 },
            );
            let r = compute_ib_stats(
                &[b(date, 11., 9., 10.), b(date + 300, 11., 9., 10.)],
                session,
                2,
                None,
            );
            assert_eq!(r.total_days, 1, "{session:?} {month}");
        }
    }
}
