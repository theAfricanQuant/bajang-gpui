//! UTC market session boxes, using only the source OHLCV bars.

use crate::indicators::OhlcvBar;

const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketSession {
    Asian,
    London,
    NewYork,
}

/// Trading session whose local open and close define a pair of UTC bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionPair {
    UsRth,
    UkRth,
    DeRth,
    JpRth,
    NySession,
    LondonSession,
    AsianSession,
}

impl SessionPair {
    pub const ALL: [Self; 7] = [
        Self::UsRth,
        Self::UkRth,
        Self::DeRth,
        Self::JpRth,
        Self::NySession,
        Self::LondonSession,
        Self::AsianSession,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::UsRth => "US RTH",
            Self::UkRth => "UK RTH",
            Self::DeRth => "DE RTH",
            Self::JpRth => "JP RTH",
            Self::NySession => "NY",
            Self::LondonSession => "LDN",
            Self::AsianSession => "ASIA",
        }
    }
}

/// Selects the conventional trading hours for a known index, metal, or FX pair.
pub fn default_session_pair_for_symbol(symbol: &str) -> SessionPair {
    let symbol = symbol.to_ascii_uppercase();
    if matches!(symbol.as_str(), "UK100" | "FTSE") {
        SessionPair::UkRth
    } else if matches!(symbol.as_str(), "DE40" | "DAX") {
        SessionPair::DeRth
    } else if matches!(symbol.as_str(), "JP225" | "NIKKEI") {
        SessionPair::JpRth
    } else if matches!(symbol.as_str(), "XAUUSD" | "GOLD") {
        SessionPair::NySession
    } else if is_fx_symbol(&symbol) {
        SessionPair::LondonSession
    } else {
        SessionPair::UsRth
    }
}

pub fn is_fx_symbol(symbol: &str) -> bool {
    let normalized = symbol.to_ascii_uppercase();
    let compact: String = normalized
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .collect();
    compact.len() == 6 && !matches!(compact.as_str(), "XAUUSD" | "XAGUSD")
}

/// Resolves local session bounds for a UTC civil date represented as days since epoch.
pub fn session_pair_bounds_utc(pair: SessionPair, date: i64) -> (i64, i64) {
    let (open_min, close_min, zone) = match pair {
        SessionPair::UsRth => (570, 960, 0),
        SessionPair::UkRth => (480, 990, 1),
        SessionPair::DeRth => (540, 1050, 3),
        SessionPair::JpRth => (540, 930, 2),
        SessionPair::NySession => (570, 1020, 0),
        SessionPair::LondonSession => (480, 990, 1),
        SessionPair::AsianSession => (540, 1080, 2),
    };
    let open = pair_local_to_utc(date, open_min, zone);
    let close = pair_local_to_utc(date, close_min, zone);
    (open, close)
}

fn pair_local_to_utc(date: i64, minute: i64, zone: u8) -> i64 {
    let base = date * DAY + minute * 60;
    let offset_hours = match zone {
        0 => {
            if us_dst(base + 12 * 3600) {
                -4
            } else {
                -5
            }
        }
        1 => {
            if uk_dst(base + 12 * 3600) {
                1
            } else {
                0
            }
        }
        2 => 9,
        3 => {
            if uk_dst(base + 12 * 3600) {
                2
            } else {
                1
            }
        }
        _ => unreachable!(),
    };
    base - offset_hours * 3600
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
    fn default_pairs_cover_indices_gold_and_fx() {
        for symbol in ["US500", "US30", "NAS100", "SPX", "NDX", "SPY", "QQQ"] {
            assert_eq!(default_session_pair_for_symbol(symbol), SessionPair::UsRth);
        }
        for symbol in ["UK100", "FTSE"] {
            assert_eq!(default_session_pair_for_symbol(symbol), SessionPair::UkRth);
        }
        for symbol in ["DE40", "DAX"] {
            assert_eq!(default_session_pair_for_symbol(symbol), SessionPair::DeRth);
        }
        for symbol in ["JP225", "NIKKEI"] {
            assert_eq!(default_session_pair_for_symbol(symbol), SessionPair::JpRth);
        }
        assert_eq!(
            default_session_pair_for_symbol("XAUUSD"),
            SessionPair::NySession
        );
        for symbol in ["EURUSD", "GBPUSD", "EURGBP"] {
            assert_eq!(
                default_session_pair_for_symbol(symbol),
                SessionPair::LondonSession
            );
        }
    }

    #[test]
    fn fx_symbol_helper_recognizes_currency_pairs() {
        assert!(is_fx_symbol("EURUSD"));
        assert!(is_fx_symbol("eur/usd"));
        assert!(is_fx_symbol("eurusd"));
        assert!(!is_fx_symbol("XAUUSD"));
        assert!(!is_fx_symbol("xauusd"));
        assert!(!is_fx_symbol("US500"));
        assert!(!is_fx_symbol("xagusd"));
        assert!(!is_fx_symbol("xAgUsD"));
    }

    #[test]
    fn pair_bounds_resolve_summer_and_winter_offsets() {
        let day = |m, d| days_from_civil(2026, m, d);
        let hour = 3600;
        let check = |pair, m, expected_open, expected_close| {
            let date = day(m, 15);
            let (open, close) = session_pair_bounds_utc(pair, date);
            assert_eq!(
                (open - date * DAY, close - date * DAY),
                (expected_open, expected_close),
                "pair={pair:?}, month={m}"
            );
        };
        check(SessionPair::UsRth, 7, 13 * hour + 30 * 60, 20 * hour);
        check(SessionPair::UsRth, 12, 14 * hour + 30 * 60, 21 * hour);
        check(SessionPair::NySession, 7, 13 * hour + 30 * 60, 21 * hour);
        check(SessionPair::NySession, 12, 14 * hour + 30 * 60, 22 * hour);
        check(SessionPair::UkRth, 7, 7 * hour, 15 * hour + 30 * 60);
        check(SessionPair::UkRth, 12, 8 * hour, 16 * hour + 30 * 60);
        check(SessionPair::DeRth, 7, 7 * hour, 15 * hour + 30 * 60);
        check(SessionPair::DeRth, 12, 8 * hour, 16 * hour + 30 * 60);
        check(SessionPair::JpRth, 7, 0, 6 * hour + 30 * 60);
        check(SessionPair::JpRth, 12, 0, 6 * hour + 30 * 60);
        check(SessionPair::AsianSession, 7, 0, 9 * hour);
        check(SessionPair::AsianSession, 12, 0, 9 * hour);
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
