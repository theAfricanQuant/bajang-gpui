//! Gap-fill study over daily OHLCV bars.
//!
//! Pure, std-only. Groups bars by UTC day (`timestamp.div_euclid(86400)`),
//! measures the gap between the prior day's last close and the latest
//! day's first open, and tracks intrabar touches of the 50% / 75% / 100%
//! retracement levels back toward the prior close. Nothing here panics on
//! empty, single-day, or non-finite input.

use crate::indicators::OhlcvBar;

/// Lifecycle state of a gap-fill study.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyStatus {
    /// The study day just opened; no fill progress yet.
    Forming,
    /// The gap is still open (not fully retraced).
    InPlay,
    /// The gap is fully filled (or the gap was flat).
    Completed,
}

/// Direction of the gap between prior close and session open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapDirection {
    Up,
    Down,
    Flat,
}

/// Retracement targets measured back toward the prior close.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapFillTargets {
    pub pct_50: f64,
    pub pct_75: f64,
    pub pct_100: f64,
}

/// A computed gap-fill study for one trading day.
///
/// `filled_*_idx` are indices *relative to the latest day's bars* (the
/// first bar of the latest UTC day is index 0), not into the input slice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapFillStudy {
    /// UTC day key (`timestamp.div_euclid(86400)`) of the study day.
    pub date_key: i64,
    pub prior_close: f64,
    pub session_open: f64,
    pub direction: GapDirection,
    /// Absolute gap size: `|session_open - prior_close|`.
    pub gap_size: f64,
    pub targets: GapFillTargets,
    pub filled_50_idx: Option<usize>,
    pub filled_75_idx: Option<usize>,
    pub filled_100_idx: Option<usize>,
    pub status: StudyStatus,
}

fn is_usable(b: &OhlcvBar) -> bool {
    b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
}

/// Compute the gap-fill study for the latest day that has a prior day.
///
/// Bars with any non-finite price field are ignored. Bars are grouped by
/// UTC day; the study uses the latest day present, with `prior_close`
/// taken from the last (by timestamp) bar of the most recent earlier day.
/// Returns `None` when no usable bars exist or when all bars fall on a
/// single day.
pub fn compute_latest_gap_fill(bars: &[OhlcvBar]) -> Option<GapFillStudy> {
    let mut valid: Vec<OhlcvBar> = bars.iter().copied().filter(is_usable).collect();
    if valid.is_empty() {
        return None;
    }
    valid.sort_by_key(|b| b.timestamp);

    let latest_day = valid.last().unwrap().timestamp.div_euclid(86400);
    let mut latest: Vec<OhlcvBar> = Vec::new();
    let mut prior_close: Option<f64> = None;
    for b in &valid {
        let day = b.timestamp.div_euclid(86400);
        if day < latest_day {
            // Bars are sorted, so the last overwrite is the latest prior day.
            prior_close = Some(b.close);
        } else if day == latest_day {
            latest.push(*b);
        }
    }
    let prior_close = prior_close?;
    let session_open = latest.first()?.open;

    let (direction, gap_size) = if session_open > prior_close {
        (GapDirection::Up, session_open - prior_close)
    } else if session_open < prior_close {
        (GapDirection::Down, prior_close - session_open)
    } else {
        (GapDirection::Flat, 0.0)
    };

    let targets = match direction {
        GapDirection::Up => GapFillTargets {
            pct_50: prior_close + gap_size * 0.50,
            pct_75: prior_close + gap_size * 0.75,
            pct_100: prior_close,
        },
        GapDirection::Down => GapFillTargets {
            pct_50: prior_close - gap_size * 0.50,
            pct_75: prior_close - gap_size * 0.75,
            pct_100: prior_close,
        },
        GapDirection::Flat => GapFillTargets {
            pct_50: prior_close,
            pct_75: prior_close,
            pct_100: prior_close,
        },
    };

    let mut filled_50_idx: Option<usize> = None;
    let mut filled_75_idx: Option<usize> = None;
    let mut filled_100_idx: Option<usize> = None;
    for (i, b) in latest.iter().enumerate() {
        // A Gap Up fills downward into the prior close: touch when low <= target.
        // A Gap Down fills upward: touch when high >= target.
        let touched = |target: f64| match direction {
            GapDirection::Down => b.high >= target,
            _ => b.low <= target,
        };
        if filled_50_idx.is_none() && touched(targets.pct_50) {
            filled_50_idx = Some(i);
        }
        if filled_75_idx.is_none() && touched(targets.pct_75) {
            filled_75_idx = Some(i);
        }
        if filled_100_idx.is_none() && touched(targets.pct_100) {
            filled_100_idx = Some(i);
        }
    }

    let status = if direction == GapDirection::Flat || filled_100_idx.is_some() {
        StudyStatus::Completed
    } else {
        StudyStatus::InPlay
    };

    Some(GapFillStudy {
        date_key: latest_day,
        prior_close,
        session_open,
        direction,
        gap_size,
        targets,
        filled_50_idx,
        filled_75_idx,
        filled_100_idx,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indicators::OhlcvBar;

    const DAY: i64 = 86_400;
    // Jan 1 2025 00:00 UTC == day 20089.
    const BASE: i64 = 20_089 * DAY;

    fn bar(day: i64, hour_min: i64, o: f64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: BASE + day * DAY + hour_min * 60,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: 100.0,
        }
    }

    #[test]
    fn empty_input_is_none() {
        assert_eq!(compute_latest_gap_fill(&[]), None);
    }

    #[test]
    fn single_day_is_none() {
        let bars = vec![bar(0, 9 * 60, 100.0, 105.0, 99.0, 104.0)];
        assert_eq!(compute_latest_gap_fill(&bars), None);
    }

    #[test]
    fn gap_up_unfilled_is_in_play() {
        let bars = vec![
            bar(0, 15 * 60, 99.0, 100.5, 98.0, 100.0),
            bar(1, 9 * 60 + 30, 102.0, 102.5, 101.6, 102.2),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Up);
        assert_eq!(s.gap_size, 2.0);
        assert_eq!(s.targets.pct_50, 101.0);
        assert_eq!(s.targets.pct_75, 101.5);
        assert_eq!(s.targets.pct_100, 100.0);
        assert_eq!(s.filled_50_idx, None);
        assert_eq!(s.filled_75_idx, None);
        assert_eq!(s.filled_100_idx, None);
        assert_eq!(s.status, StudyStatus::InPlay);
        assert_eq!(s.date_key, 20089 + 1);
        assert_eq!(s.prior_close, 100.0);
        assert_eq!(s.session_open, 102.0);
    }

    #[test]
    fn gap_up_partial_50_75_fill() {
        // Second bar dips to 100.9: fills 50% (<=101) and 75% (<=101.5) but not 100%.
        let bars = vec![
            bar(0, 15 * 60, 99.0, 100.5, 98.0, 100.0),
            bar(1, 9 * 60 + 30, 102.0, 102.5, 101.6, 102.2),
            bar(1, 10 * 60, 101.6, 101.7, 100.9, 101.2),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Up);
        assert_eq!(s.filled_50_idx, Some(1));
        assert_eq!(s.filled_75_idx, Some(1));
        assert_eq!(s.filled_100_idx, None);
        assert_eq!(s.status, StudyStatus::InPlay);
    }

    #[test]
    fn gap_up_full_fill_is_completed() {
        let bars = vec![
            bar(0, 15 * 60, 99.0, 100.5, 98.0, 100.0),
            bar(1, 9 * 60 + 30, 102.0, 102.5, 101.6, 102.2),
            bar(1, 10 * 60, 101.6, 101.7, 99.8, 100.5),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.filled_50_idx, Some(1));
        assert_eq!(s.filled_75_idx, Some(1));
        assert_eq!(s.filled_100_idx, Some(1));
        assert_eq!(s.status, StudyStatus::Completed);
    }

    #[test]
    fn gap_down_unfilled_is_in_play() {
        // Gap down of 2.0: targets 99 / 98.5 / 98; price never trades back up.
        let bars = vec![
            bar(0, 15 * 60, 101.0, 101.5, 99.5, 100.0),
            bar(1, 9 * 60 + 30, 98.0, 98.4, 97.5, 97.8),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Down);
        assert_eq!(s.gap_size, 2.0);
        assert_eq!(s.targets.pct_50, 99.0);
        assert_eq!(s.targets.pct_75, 98.5);
        assert_eq!(s.targets.pct_100, 100.0);
        assert_eq!(s.filled_50_idx, None);
        assert_eq!(s.filled_100_idx, None);
        assert_eq!(s.status, StudyStatus::InPlay);
    }

    #[test]
    fn gap_down_filled_is_completed() {
        let bars = vec![
            bar(0, 15 * 60, 101.0, 101.5, 99.5, 100.0),
            bar(1, 9 * 60 + 30, 98.0, 98.4, 97.5, 97.8),
            bar(1, 10 * 60, 97.8, 100.1, 97.7, 99.9),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Down);
        assert_eq!(s.filled_50_idx, Some(1));
        assert_eq!(s.filled_75_idx, Some(1));
        assert_eq!(s.filled_100_idx, Some(1));
        assert_eq!(s.status, StudyStatus::Completed);
    }

    #[test]
    fn flat_gap_is_completed() {
        let bars = vec![
            bar(0, 15 * 60, 99.0, 100.5, 98.0, 100.0),
            bar(1, 9 * 60 + 30, 100.0, 101.0, 99.5, 100.8),
        ];
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Flat);
        assert_eq!(s.gap_size, 0.0);
        assert_eq!(s.targets.pct_50, 100.0);
        assert_eq!(s.targets.pct_100, 100.0);
        assert_eq!(s.status, StudyStatus::Completed);
    }

    #[test]
    fn non_finite_bars_are_ignored() {
        let mut bars = vec![
            OhlcvBar { timestamp: BASE, open: f64::NAN, high: 1.0, low: 0.5, close: 100.0, volume: 1.0 },
            bar(0, 15 * 60, 99.0, 100.5, 98.0, 100.0),
            bar(1, 9 * 60 + 30, 102.0, 102.5, 101.5, 102.2),
        ];
        // A NaN high on day 1's second bar must not corrupt the study.
        bars.push(OhlcvBar { timestamp: BASE + DAY + 11 * 3600, open: 101.0, high: f64::INFINITY, low: 100.0, close: 100.2, volume: 1.0 });
        let s = compute_latest_gap_fill(&bars).unwrap();
        assert_eq!(s.direction, GapDirection::Up);
        assert_eq!(s.status, StudyStatus::InPlay);
        // All-non-finite input degrades safely.
        let junk = vec![OhlcvBar { timestamp: BASE, open: f64::NAN, high: f64::NAN, low: f64::NAN, close: f64::NAN, volume: 0.0 }];
        assert_eq!(compute_latest_gap_fill(&junk), None);
    }
}
