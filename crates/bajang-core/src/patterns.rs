//! Pure price action studies over OHLCV bars, grouped by UTC day where needed.

use crate::gap_fill::StudyStatus;
use crate::indicators::OhlcvBar;

fn finite_prices(bar: &OhlcvBar) -> bool {
    bar.open.is_finite() && bar.high.is_finite() && bar.low.is_finite() && bar.close.is_finite()
}

/// Return indices whose high/low range is contained by the preceding bar.
/// Equal ranges count as inside bars; both bars must have finite price fields.
pub fn inside_bar_indices(bars: &[OhlcvBar]) -> Vec<usize> {
    (1..bars.len())
        .filter(|&i| {
            let current = &bars[i];
            let previous = &bars[i - 1];
            finite_prices(current)
                && finite_prices(previous)
                && current.high <= previous.high
                && current.low >= previous.low
        })
        .collect()
}

/// Daily range comparison for the latest UTC day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutsideDayResult {
    pub date_key: i64,
    pub prior_high: f64,
    pub prior_low: f64,
    pub high: f64,
    pub low: f64,
    pub broke_high: bool,
    pub broke_low: bool,
    pub is_outside: bool,
    pub status: StudyStatus,
}

/// Compare the latest UTC day's high/low with the most recent prior UTC day.
/// Non-finite price bars are ignored; timestamps need not be pre-sorted.
pub fn latest_outside_day(bars: &[OhlcvBar]) -> Option<OutsideDayResult> {
    let mut valid: Vec<_> = bars.iter().filter(|b| finite_prices(b)).collect();
    valid.sort_by_key(|b| b.timestamp);
    let latest = valid.last()?.timestamp.div_euclid(86_400);
    let prior_key = valid
        .iter()
        .map(|bar| bar.timestamp.div_euclid(86_400))
        .filter(|&day| day < latest)
        .max()?;
    let (mut prior_high, mut prior_low) = (f64::NEG_INFINITY, f64::INFINITY);
    let (mut high, mut low) = (f64::NEG_INFINITY, f64::INFINITY);
    for bar in valid {
        let day = bar.timestamp.div_euclid(86_400);
        if day == latest {
            high = high.max(bar.high);
            low = low.min(bar.low);
        } else if day == prior_key {
            prior_high = prior_high.max(bar.high);
            prior_low = prior_low.min(bar.low);
        }
    }
    let broke_high = high > prior_high;
    let broke_low = low < prior_low;
    let is_outside = broke_high && broke_low;
    Some(OutsideDayResult {
        date_key: latest,
        prior_high,
        prior_low,
        high,
        low,
        broke_high,
        broke_low,
        is_outside,
        status: if is_outside {
            StudyStatus::Completed
        } else {
            StudyStatus::InPlay
        },
    })
}

/// Direction of the opening candle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandleDirection {
    Bullish,
    Bearish,
    Doji,
}

/// Opening range candle and continuation state for the latest UTC day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpeningCandleContinuation {
    pub date_key: i64,
    pub window_bars: usize,
    pub open: f64,
    pub close: f64,
    pub high: f64,
    pub low: f64,
    pub direction: CandleDirection,
    pub session_close: f64,
    pub continued: Option<bool>,
    pub status: StudyStatus,
}

/// Measure the first `window_bars` bars of the latest UTC day. A short day
/// returns a Forming result from available bars. Doji candles have no
/// continuation direction and are marked Completed.
pub fn latest_opening_candle_continuation(
    bars: &[OhlcvBar],
    window_bars: usize,
) -> Option<OpeningCandleContinuation> {
    if window_bars == 0 {
        return None;
    }
    let mut day_bars: Vec<_> = bars.iter().filter(|b| finite_prices(b)).collect();
    day_bars.sort_by_key(|b| b.timestamp);
    let date_key = day_bars.last()?.timestamp.div_euclid(86_400);
    day_bars.retain(|b| b.timestamp.div_euclid(86_400) == date_key);
    let complete = day_bars.len() >= window_bars;
    let count = day_bars.len().min(window_bars);
    let opening = &day_bars[..count];
    let first = *opening.first()?;
    let last_opening = *opening.last()?;
    let open = first.open;
    let close = last_opening.close;
    let high = opening
        .iter()
        .map(|b| b.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let low = opening.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
    let session_close = day_bars.last()?.close;
    let direction = if close > open {
        CandleDirection::Bullish
    } else if close < open {
        CandleDirection::Bearish
    } else {
        CandleDirection::Doji
    };
    let continued = if !complete || direction == CandleDirection::Doji {
        None
    } else {
        Some(match direction {
            CandleDirection::Bullish => session_close > close,
            CandleDirection::Bearish => session_close < close,
            CandleDirection::Doji => false,
        })
    };
    Some(OpeningCandleContinuation {
        date_key,
        window_bars,
        open,
        close,
        high,
        low,
        direction,
        session_close,
        continued,
        status: if !complete {
            StudyStatus::Forming
        } else if direction == CandleDirection::Doji {
            StudyStatus::Completed
        } else {
            StudyStatus::InPlay
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(timestamp: i64, open: f64, high: f64, low: f64, close: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp,
            open,
            high,
            low,
            close,
            volume: 1.0,
        }
    }

    #[test]
    fn inside_bars_cover_ranges_and_invalid_inputs() {
        let bars = [
            bar(0, 5., 10., 2., 6.),
            bar(1, 5., 9., 3., 6.),
            bar(2, 5., 9., 3., 6.),
            bar(3, 5., 11., 2., 6.),
            bar(4, f64::NAN, 9., 3., 6.),
        ];
        assert_eq!(inside_bar_indices(&bars), vec![1, 2]);
        assert!(inside_bar_indices(&[]).is_empty());
        assert!(inside_bar_indices(&bars[..1]).is_empty());
    }

    #[test]
    fn outside_day_requires_both_breaks_and_prior_day() {
        let cases = [
            (bar(86_400, 5., 12., 0., 5.), true, true, true),
            (bar(86_400, 5., 12., 3., 5.), true, false, false),
            (bar(86_400, 5., 9., 3., 5.), false, false, false),
        ];
        for (latest, bh, bl, outside) in cases {
            let result = latest_outside_day(&[bar(0, 5., 10., 2., 5.), latest]).unwrap();
            assert_eq!(
                (result.broke_high, result.broke_low, result.is_outside),
                (bh, bl, outside)
            );
        }
        assert!(latest_outside_day(&[bar(0, 5., 10., 2., 5.)]).is_none());
    }

    #[test]
    fn outside_day_uses_only_the_most_recent_prior_day() {
        let result = latest_outside_day(&[
            bar(0, 50., 100., -20., 50.),
            bar(86_400, 5., 10., 2., 5.),
            bar(2 * 86_400, 5., 11., 1., 5.),
        ])
        .unwrap();
        assert_eq!((result.prior_high, result.prior_low), (10., 2.));
        assert!(result.broke_high);
        assert!(result.broke_low);
    }

    #[test]
    fn outside_day_ignores_non_finite_bars() {
        let result = latest_outside_day(&[
            bar(0, 5., 10., 2., 5.),
            bar(1, 5., 500., 1., f64::NAN),
            bar(86_400, 5., 11., 1., 5.),
            bar(86_401, 5., 900., -100., f64::INFINITY),
        ])
        .unwrap();
        assert_eq!((result.prior_high, result.prior_low), (10., 2.));
        assert_eq!((result.high, result.low), (11., 1.));
        assert!(result.is_outside);
    }

    #[test]
    fn opening_continuation_bullish_bearish_doji_and_forming() {
        for (opening_close, session_close, expected) in [
            (12., 13., Some(true)),
            (12., 11., Some(false)),
            (8., 7., Some(true)),
            (8., 9., Some(false)),
            (10., 11., None),
        ] {
            let result = latest_opening_candle_continuation(
                &[
                    bar(86_400, 10., 12., 8., opening_close),
                    bar(86_401, 10., 12., 8., session_close),
                ],
                1,
            )
            .unwrap();
            assert_eq!(result.continued, expected);
        }
        let forming =
            latest_opening_candle_continuation(&[bar(86_400, 1., 2., 0., 2.)], 2).unwrap();
        assert_eq!(forming.status, StudyStatus::Forming);
        assert_eq!(forming.continued, None);
        let bearish_forming =
            latest_opening_candle_continuation(&[bar(86_400, 10., 11., 7., 8.)], 2).unwrap();
        assert_eq!(bearish_forming.direction, CandleDirection::Bearish);
        assert_eq!(bearish_forming.status, StudyStatus::Forming);
        assert_eq!(bearish_forming.continued, None);
        assert!(latest_opening_candle_continuation(&[], 1).is_none());
        assert!(latest_opening_candle_continuation(&[bar(0, 1., 2., 0., 1.)], 0).is_none());
    }
}
