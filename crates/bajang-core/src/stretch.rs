//! Strictly causal daily breakout stretch calculations.
use crate::indicators::OhlcvBar;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum StretchSpec {
    None,
    WilliamsPriorDayRange { multiple: f64 },
    WilderAtr { period: usize, multiple: f64 },
    SheldonKnightThreeDayRange { multiple: f64 },
    TobyCrabelTenDayOpenExtreme { multiple: f64 },
}

impl StretchSpec {
    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "None",
            Self::WilliamsPriorDayRange { .. } => "Williams Range",
            Self::WilderAtr { .. } => "ATR",
            Self::SheldonKnightThreeDayRange { .. } => "Sheldon Knight 3D",
            Self::TobyCrabelTenDayOpenExtreme { .. } => "Crabel 10D",
        }
    }

    pub fn default_presets() -> [StretchSpec; 5] {
        [
            Self::None,
            Self::WilliamsPriorDayRange { multiple: 0.25 },
            Self::WilderAtr {
                period: 5,
                multiple: 0.25,
            },
            Self::SheldonKnightThreeDayRange { multiple: 1.0 },
            Self::TobyCrabelTenDayOpenExtreme { multiple: 1.0 },
        ]
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DailyOhlc {
    pub day_key: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

/// Causal daily anchor used by volatility breakout studies.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReferenceAnchor {
    TodayOpen,
    PriorClose,
    PriorHigh,
    PriorLow,
    PriorHl2,
    PriorHlc3,
    PriorOhlc4,
    PriorHlcc4,
}

/// Returns one Base Price per NY trading day. Every prior-day anchor uses
/// only the previous completed aggregate; TodayOpen uses the current day open.
pub fn compute_reference_prices(days: &[DailyOhlc], anchor: ReferenceAnchor) -> Vec<Option<f64>> {
    days.iter()
        .enumerate()
        .map(|(i, day)| {
            let value = match anchor {
                ReferenceAnchor::TodayOpen => day.open,
                _ => {
                    let prior = days.get(i.checked_sub(1)?)?;
                    match anchor {
                        ReferenceAnchor::PriorClose => prior.close,
                        ReferenceAnchor::PriorHigh => prior.high,
                        ReferenceAnchor::PriorLow => prior.low,
                        ReferenceAnchor::PriorHl2 => (prior.high + prior.low) / 2.0,
                        ReferenceAnchor::PriorHlc3 => (prior.high + prior.low + prior.close) / 3.0,
                        ReferenceAnchor::PriorOhlc4 => {
                            (prior.open + prior.high + prior.low + prior.close) / 4.0
                        }
                        ReferenceAnchor::PriorHlcc4 => {
                            (prior.high + prior.low + 2.0 * prior.close) / 4.0
                        }
                        ReferenceAnchor::TodayOpen => unreachable!(),
                    }
                }
            };
            value.is_finite().then_some(value)
        })
        .collect()
}

fn finite(b: &DailyOhlc) -> bool {
    b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
}

pub fn compute_stretch_series(days: &[DailyOhlc], spec: StretchSpec) -> Vec<Option<f64>> {
    if matches!(spec, StretchSpec::None) {
        return vec![Some(0.0); days.len()];
    }
    let multiple = match spec {
        StretchSpec::None => unreachable!(),
        StretchSpec::WilliamsPriorDayRange { multiple } => multiple,
        StretchSpec::WilderAtr { period, multiple } => {
            if period == 0 {
                return vec![None; days.len()];
            }
            multiple
        }
        StretchSpec::SheldonKnightThreeDayRange { multiple } => multiple,
        StretchSpec::TobyCrabelTenDayOpenExtreme { multiple } => multiple,
    };
    if !multiple.is_finite() || multiple < 0.0 {
        return vec![None; days.len()];
    }
    let mut out = vec![None; days.len()];
    match spec {
        StretchSpec::WilliamsPriorDayRange { .. } => {
            for i in 1..days.len() {
                let b = &days[i - 1];
                if finite(b) {
                    out[i] = Some((b.high - b.low) * multiple);
                }
            }
        }
        StretchSpec::SheldonKnightThreeDayRange { .. } => {
            for i in 3..days.len() {
                let prior = &days[i - 3..i];
                if prior.iter().all(finite) {
                    let high = prior
                        .iter()
                        .map(|b| b.high)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let low = prior.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
                    out[i] = Some((high - low) * multiple);
                }
            }
        }
        StretchSpec::TobyCrabelTenDayOpenExtreme { .. } => {
            for i in 10..days.len() {
                let prior = &days[i - 10..i];
                if prior.iter().all(finite) {
                    let mean = prior
                        .iter()
                        .map(|b| (b.high - b.open).min(b.open - b.low))
                        .sum::<f64>()
                        / 10.0;
                    out[i] = Some(mean * multiple);
                }
            }
        }
        StretchSpec::WilderAtr { period, .. } => {
            if days.len() <= period {
                return out;
            }
            let mut tr = Vec::with_capacity(days.len());
            for (i, b) in days.iter().enumerate() {
                if !finite(b) {
                    tr.push(None);
                    continue;
                }
                let range = if i == 0 {
                    b.high - b.low
                } else if finite(&days[i - 1]) {
                    (b.high - b.low)
                        .max((b.high - days[i - 1].close).abs())
                        .max((b.low - days[i - 1].close).abs())
                } else {
                    tr.push(None);
                    continue;
                };
                tr.push(range.is_finite().then_some(range));
            }
            // Match sim_lab: seed from true ranges [0..period], and expose the
            // value at day period (the ATR known at the end of day period-1).
            let seed = match tr[..period]
                .iter()
                .try_fold(0.0, |sum, x| x.map(|v| sum + v))
            {
                Some(sum) => sum / period as f64,
                None => return out,
            };
            if !seed.is_finite() {
                return out;
            }
            let mut previous = seed;
            out[period] = Some(previous * multiple);
            let mut valid = true;
            for i in period..days.len() {
                let Some(range) = tr[i] else {
                    valid = false;
                    continue;
                };
                if !valid {
                    continue;
                }
                previous = (previous * (period as f64 - 1.0) + range) / period as f64;
                if i + 1 < days.len() && previous.is_finite() {
                    out[i + 1] = Some(previous * multiple);
                }
            }
        }
        StretchSpec::None => {}
    }
    out
}

pub fn apply_stretch_to_ib(ib_high: f64, ib_low: f64, stretch: f64) -> (f64, f64) {
    (ib_high + stretch, ib_low - stretch)
}

const DAY: i64 = 86_400;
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
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = days_from_civil(y, m, 1);
    let weekday = (first + 4).rem_euclid(7);
    let first_sunday = 1 + (7 - weekday) % 7;
    first_sunday + 7 * (n - 1)
}
fn ny_dst(ts: i64) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    let start = days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600;
    let end = days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600;
    ts >= start && ts < end
}

/// Aggregates UTC timestamped bars into NY trading days (17:00 ET boundary).
/// Returned days are chronological; weekend trading dates and invalid bars are skipped.
pub fn aggregate_ny_days(bars: &[OhlcvBar]) -> Vec<DailyOhlc> {
    let mut sorted: Vec<_> = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect();
    sorted.sort_by_key(|b| b.timestamp);
    let mut out: Vec<DailyOhlc> = Vec::new();
    for b in sorted {
        let local = b.timestamp
            + if ny_dst(b.timestamp) {
                -4 * 3600
            } else {
                -5 * 3600
            };
        let mut key = local.div_euclid(DAY);
        if local.rem_euclid(DAY) >= 17 * 3600 {
            key += 1;
        }
        // At 17:00 ET, the newly opened trading session is keyed by its close date.
        let weekday = (key + 4).rem_euclid(7); // Sunday=0
        if weekday == 0 || weekday == 6 {
            continue;
        }
        match out.last_mut() {
            Some(day) if day.day_key == key => {
                day.high = day.high.max(b.high);
                day.low = day.low.min(b.low);
                day.close = b.close;
            }
            _ => out.push(DailyOhlc {
                day_key: key,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn days(n: usize) -> Vec<DailyOhlc> {
        (0..n)
            .map(|i| DailyOhlc {
                day_key: i as i64,
                open: 10.0,
                high: 12.0 + i as f64,
                low: 8.0,
                close: 10.0 + i as f64,
            })
            .collect()
    }
    #[test]
    fn none_is_zero_for_every_day() {
        assert_eq!(
            compute_stretch_series(&days(3), StretchSpec::None),
            vec![Some(0.0); 3]
        );
        assert!(compute_stretch_series(&[], StretchSpec::None).is_empty());
    }
    #[test]
    fn williams_uses_prior_completed_day_only() {
        let mut d = days(3);
        let expected =
            compute_stretch_series(&d, StretchSpec::WilliamsPriorDayRange { multiple: 0.5 });
        assert_eq!(expected, vec![None, Some(2.0), Some(2.5)]);
        d[2].high = 10_000.0;
        assert_eq!(
            compute_stretch_series(&d, StretchSpec::WilliamsPriorDayRange { multiple: 0.5 })[2],
            Some(2.5)
        );
    }
    #[test]
    fn sheldon_knight_uses_prior_three() {
        let got = compute_stretch_series(
            &days(5),
            StretchSpec::SheldonKnightThreeDayRange { multiple: 1.0 },
        );
        assert_eq!(&got[..3], &[None, None, None]);
        assert_eq!(got[3], Some(6.0));
        assert_eq!(got[4], Some(7.0));
    }
    #[test]
    fn crabel_uses_prior_ten_average() {
        let got = compute_stretch_series(
            &days(12),
            StretchSpec::TobyCrabelTenDayOpenExtreme { multiple: 1.0 },
        );
        assert!(got[..10].iter().all(Option::is_none));
        assert_eq!(got[10], Some(2.0));
        assert_eq!(got[11], Some(2.0));
    }
    #[test]
    fn atr_matches_sim_lab_seed_and_wilder_smoothing() {
        let mut d = days(5);
        d[0] = DailyOhlc {
            day_key: 0,
            open: 10.,
            high: 12.,
            low: 8.,
            close: 10.,
        };
        d[1] = DailyOhlc {
            day_key: 1,
            open: 10.,
            high: 13.,
            low: 9.,
            close: 12.,
        };
        d[2] = DailyOhlc {
            day_key: 2,
            open: 12.,
            high: 15.,
            low: 11.,
            close: 10.,
        };
        d[3] = DailyOhlc {
            day_key: 3,
            open: 14.,
            high: 16.,
            low: 12.,
            close: 13.,
        };
        d[4] = DailyOhlc {
            day_key: 4,
            open: 13.,
            high: 18.,
            low: 12.,
            close: 17.,
        };
        let got = compute_stretch_series(
            &d,
            StretchSpec::WilderAtr {
                period: 3,
                multiple: 1.0,
            },
        );
        // TRs begin 4, 4, 4, 6: seed 4, then (2*4+6)/3.
        assert_eq!(got[0], None);
        assert_eq!(got[1], None);
        assert_eq!(got[2], None);
        assert_eq!(got[3], Some(4.0));
        assert_eq!(got[4], Some(14.0 / 3.0));
    }
    #[test]
    fn invalid_inputs_and_empty_are_safe() {
        let d = days(12);
        for multiple in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(
                compute_stretch_series(&d, StretchSpec::WilliamsPriorDayRange { multiple })
                    .iter()
                    .all(Option::is_none)
            );
        }
        assert!(compute_stretch_series(
            &d,
            StretchSpec::WilderAtr {
                period: 0,
                multiple: 1.
            }
        )
        .iter()
        .all(Option::is_none));
        assert!(compute_stretch_series(
            &[],
            StretchSpec::WilderAtr {
                period: 14,
                multiple: 1.
            }
        )
        .is_empty());
        let mut bad = d;
        bad[1].close = f64::NAN;
        assert_eq!(
            compute_stretch_series(&bad, StretchSpec::WilliamsPriorDayRange { multiple: 1. })[2],
            None
        );
        assert_eq!(
            compute_stretch_series(
                &bad,
                StretchSpec::SheldonKnightThreeDayRange { multiple: 1. }
            )[4],
            None
        );
        assert_eq!(
            compute_stretch_series(
                &bad,
                StretchSpec::TobyCrabelTenDayOpenExtreme { multiple: 1. }
            )[10],
            None
        );
    }
    #[test]
    fn ib_stretch_is_symmetric() {
        assert_eq!(apply_stretch_to_ib(110.0, 100.0, 2.5), (112.5, 97.5));
    }

    #[test]
    fn reference_anchors_use_expected_daily_prices_and_prior_days() {
        let d = vec![
            DailyOhlc {
                day_key: 1,
                open: 10.,
                high: 14.,
                low: 6.,
                close: 12.,
            },
            DailyOhlc {
                day_key: 2,
                open: 20.,
                high: 28.,
                low: 16.,
                close: 24.,
            },
        ];
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::TodayOpen),
            vec![Some(10.), Some(20.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorClose),
            vec![None, Some(12.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorHigh),
            vec![None, Some(14.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorLow),
            vec![None, Some(6.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorHl2),
            vec![None, Some(10.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorHlc3),
            vec![None, Some(32. / 3.)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorOhlc4),
            vec![None, Some(10.5)]
        );
        assert_eq!(
            compute_reference_prices(&d, ReferenceAnchor::PriorHlcc4),
            vec![None, Some(11.)]
        );
    }

    #[test]
    fn reference_anchor_is_strictly_causal() {
        let mut d = days(3);
        let first = compute_reference_prices(&d, ReferenceAnchor::PriorHigh);
        d[2].high = 10_000.;
        let changed_future = compute_reference_prices(&d, ReferenceAnchor::PriorHigh);
        assert_eq!(first[0], changed_future[0]);
        assert_eq!(first[1], changed_future[1]);
        assert_eq!(changed_future[2], Some(d[1].high));
    }

    #[test]
    fn prior_close_is_last_bar_before_ny_close_in_est_and_edt() {
        fn bar(ts: i64, open: f64, close: f64) -> OhlcvBar {
            OhlcvBar {
                timestamp: ts,
                open,
                high: open.max(close),
                low: open.min(close),
                close,
                volume: 1.0,
            }
        }
        for (day, close_utc_hour) in [
            (days_from_civil(2026, 2, 10), 22),
            (days_from_civil(2026, 7, 8), 21),
        ] {
            let ny_close = day * DAY + close_utc_hour * 3600;
            let bars = vec![
                bar(ny_close - 300, 100.0, 101.0), // final completed bar before 17:00 ET
                bar(ny_close, 102.0, 103.0),       // 17:00 bar opens the next NY day
                bar(ny_close + 300, 104.0, 105.0),
            ];
            let days = aggregate_ny_days(&bars);
            assert_eq!(days.len(), 2);
            assert_eq!(days[0].close, 101.0);
            assert_eq!(
                compute_reference_prices(&days, ReferenceAnchor::PriorClose),
                vec![None, Some(101.0)]
            );
        }
    }
}
