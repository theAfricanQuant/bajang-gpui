//! UTC market session boxes, using only the source OHLCV bars.

use crate::indicators::OhlcvBar;

const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketSession {
    Asian,
    London,
    NewYork,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionBox {
    pub session: MarketSession,
    pub date_key: i64,
    pub start_idx: usize,
    pub end_idx: usize,
    pub high: f64,
    pub low: f64,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn weekday(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = 1 + (7 - weekday(days_from_civil(y, m, 1))) % 7;
    first + 7 * (n - 1)
}
fn last_sunday(y: i64, m: i64) -> i64 {
    let next = if m == 12 {
        days_from_civil(y + 1, 1, 1)
    } else {
        days_from_civil(y, m + 1, 1)
    };
    next - 1 - weekday(next - 1)
}
fn us_dst(ts: i64) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    let start = days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600;
    let end = days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600;
    ts >= start && ts < end
}
fn uk_dst(ts: i64) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    let start = last_sunday(y, 3) * DAY + 3600;
    let end = last_sunday(y, 10) * DAY + 3600;
    ts >= start && ts < end
}

/// Build one box per session and UTC date from finite OHLC bars.
pub fn compute_session_boxes(bars: &[OhlcvBar]) -> Vec<SessionBox> {
    let mut boxes: Vec<SessionBox> = Vec::new();
    for (idx, bar) in bars.iter().enumerate() {
        if !(bar.open.is_finite()
            && bar.high.is_finite()
            && bar.low.is_finite()
            && bar.close.is_finite())
        {
            continue;
        }
        let date_key = bar.timestamp.div_euclid(DAY);
        let minute = bar.timestamp.rem_euclid(DAY) / 60;
        let london = if uk_dst(bar.timestamp) {
            (7 * 60, 15 * 60 + 30)
        } else {
            (8 * 60, 16 * 60 + 30)
        };
        let ny = if us_dst(bar.timestamp) {
            (13 * 60 + 30, 20 * 60)
        } else {
            (14 * 60 + 30, 21 * 60)
        };
        for (session, (start, end)) in [
            (MarketSession::Asian, (0, 9 * 60)),
            (MarketSession::London, london),
            (MarketSession::NewYork, ny),
        ] {
            if minute < start || minute >= end {
                continue;
            }
            if let Some(b) = boxes
                .iter_mut()
                .find(|b| b.session == session && b.date_key == date_key)
            {
                b.start_idx = b.start_idx.min(idx);
                b.end_idx = b.end_idx.max(idx);
                b.high = b.high.max(bar.high);
                b.low = b.low.min(bar.low);
            } else {
                boxes.push(SessionBox {
                    session,
                    date_key,
                    start_idx: idx,
                    end_idx: idx,
                    high: bar.high,
                    low: bar.low,
                });
            }
        }
    }
    boxes.sort_by_key(|b| {
        (
            b.date_key,
            b.start_idx,
            match b.session {
                MarketSession::Asian => 0,
                MarketSession::London => 1,
                MarketSession::NewYork => 2,
            },
        )
    });
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ts(y: i64, m: i64, d: i64, h: i64, min: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * 3600 + min * 60
    }
    fn bar(t: i64, high: f64, low: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: t,
            open: 1.0,
            high,
            low,
            close: 1.0,
            volume: 1.0,
        }
    }
    fn has_at(date: i64, session: MarketSession, time: i64) -> bool {
        let b = compute_session_boxes(&[bar(time, 2.0, 0.0)]);
        b.iter().any(|x| x.session == session && x.date_key == date)
    }

    #[test]
    fn empty_is_empty() {
        assert!(compute_session_boxes(&[]).is_empty());
    }
    #[test]
    fn non_finite_skipped() {
        let mut b = bar(ts(2026, 7, 15, 8, 0), 2.0, 0.0);
        b.close = f64::NAN;
        assert!(compute_session_boxes(&[b]).is_empty());
    }
    #[test]
    fn asian_boundaries_and_indices_aggregation() {
        let bars = [
            bar(ts(2026, 7, 15, 0, 0), 4.0, 2.0),
            bar(ts(2026, 7, 15, 8, 55), 8.0, -1.0),
            bar(ts(2026, 7, 15, 9, 0), 99.0, -99.0),
        ];
        let b = compute_session_boxes(&bars);
        let a = b
            .iter()
            .find(|x| x.session == MarketSession::Asian)
            .unwrap();
        assert_eq!((a.start_idx, a.end_idx, a.high, a.low), (0, 1, 8.0, -1.0));
    }
    #[test]
    fn london_windows_follow_dst() {
        for (d, start, end) in [(15, 7 * 60, 15 * 60 + 29), (15, 8 * 60, 16 * 60 + 29)] {
            let month = if start == 420 { 7 } else { 12 };
            let day = if month == 7 { d } else { d };
            assert!(has_at(
                days_from_civil(2026, month, day),
                MarketSession::London,
                ts(2026, month, day, start / 60, start % 60)
            ));
            assert!(!has_at(
                days_from_civil(2026, month, day),
                MarketSession::London,
                ts(2026, month, day, (end + 1) / 60, (end + 1) % 60)
            ));
        }
    }
    #[test]
    fn new_york_windows_follow_dst() {
        for (month, start, end) in [(7, 13 * 60 + 30, 20 * 60), (12, 14 * 60 + 30, 21 * 60)] {
            let day = 15;
            assert!(has_at(
                days_from_civil(2026, month, day),
                MarketSession::NewYork,
                ts(2026, month, day, start / 60, start % 60)
            ));
            assert!(!has_at(
                days_from_civil(2026, month, day),
                MarketSession::NewYork,
                ts(2026, month, day, end / 60, end % 60)
            ));
        }
    }
    #[test]
    fn dst_calendar_boundaries_2026() {
        for (m, d, want) in [(3, 7, false), (3, 9, true), (10, 30, true), (11, 2, false)] {
            assert_eq!(us_dst(ts(2026, m, d, 12, 0)), want);
        }
        for (m, d, want) in [
            (3, 27, false),
            (3, 30, true),
            (10, 23, true),
            (10, 26, false),
        ] {
            assert_eq!(uk_dst(ts(2026, m, d, 12, 0)), want);
        }
    }
}
