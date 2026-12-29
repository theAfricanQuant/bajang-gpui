//! Pure, std-only technical indicators.
//!
//! Every function returns a `Vec<Option<f64>>` aligned 1:1 with the input
//! length. `None` marks positions with insufficient history or invalid
//! inputs (non-finite values, zero cumulative volume, etc.). Nothing here
//! ever panics on empty input, `period == 0`, or `period > len`.

/// One OHLCV bar. Defined here so bajang-core stays independent of
/// bajang-data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OhlcvBar {
    pub timestamp: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

fn finite_window(values: &[f64], start: usize, end: usize) -> Option<f64> {
    let mut sum = 0.0;
    for &v in &values[start..end] {
        if !v.is_finite() {
            return None;
        }
        sum += v;
    }
    Some(sum)
}

/// Simple moving average.
///
/// `None` where `period == 0`, index `< period - 1`, or the window contains
/// a non-finite value.
pub fn sma(values: &[f64], period: usize) -> Vec<Option<f64>> {
    if period == 0 || values.is_empty() {
        return vec![None; values.len()];
    }
    let mut out = vec![None; values.len()];
    if period > values.len() {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate().skip(period - 1) {
        *slot = finite_window(values, i + 1 - period, i + 1).map(|sum| sum / period as f64);
    }
    out
}

/// Exponential moving average seeded with the SMA of the first `period`
/// finite values. Multiplier is `2.0 / (period as f64 + 1.0)`.
///
/// `None` until the seed is complete; positions whose value is non-finite
/// carry the previous EMA forward as `None` (insufficient valid data at
/// that exact index).
pub fn ema(values: &[f64], period: usize) -> Vec<Option<f64>> {
    if period == 0 || values.is_empty() {
        return vec![None; values.len()];
    }
    let mut out = vec![None; values.len()];
    if period > values.len() {
        return out;
    }
    let seed = match finite_window(values, 0, period) {
        Some(s) => s / period as f64,
        None => return out,
    };
    out[period - 1] = Some(seed);
    let mult = 2.0 / (period as f64 + 1.0);
    let mut prev = seed;
    for (i, &v) in values.iter().enumerate().skip(period) {
        if v.is_finite() {
            prev = v * mult + prev * (1.0 - mult);
            out[i] = Some(prev);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct BollingerBands {
    pub middle: Vec<Option<f64>>,
    pub upper: Vec<Option<f64>>,
    pub lower: Vec<Option<f64>>,
}

/// Simple moving average with population standard deviation bands.
pub fn bollinger(closes: &[f64], period: usize, std_mult: f64) -> BollingerBands {
    let mut result = BollingerBands {
        middle: vec![None; closes.len()],
        upper: vec![None; closes.len()],
        lower: vec![None; closes.len()],
    };
    if period == 0 || period > closes.len() || !std_mult.is_finite() {
        return result;
    }
    for i in period - 1..closes.len() {
        let start = i + 1 - period;
        if let Some(sum) = finite_window(closes, start, i + 1) {
            let mean = sum / period as f64;
            let variance = closes[start..=i]
                .iter()
                .map(|v| {
                    let d = *v - mean;
                    d * d
                })
                .sum::<f64>()
                / period as f64;
            let deviation = variance.sqrt();
            let upper = mean + std_mult * deviation;
            let lower = mean - std_mult * deviation;
            if mean.is_finite() && deviation.is_finite() && upper.is_finite() && lower.is_finite() {
                result.middle[i] = Some(mean);
                result.upper[i] = Some(upper);
                result.lower[i] = Some(lower);
            }
        }
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MacdVariant {
    #[default]
    ClassicEma,
    ZeroLagDema,
    Sma,
}
impl MacdVariant {
    pub const ALL: &'static [MacdVariant] = &[
        MacdVariant::ClassicEma,
        MacdVariant::ZeroLagDema,
        MacdVariant::Sma,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            Self::ClassicEma => "Classic (EMA)",
            Self::ZeroLagDema => "Zero-Lag (DEMA)",
            Self::Sma => "SMA",
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct MacdResult {
    pub macd: Vec<Option<f64>>,
    pub signal: Vec<Option<f64>>,
    pub histogram: Vec<Option<f64>>,
}

pub fn macd(
    closes: &[f64],
    fast: usize,
    slow: usize,
    signal: usize,
    variant: MacdVariant,
) -> MacdResult {
    let none = || MacdResult {
        macd: vec![None; closes.len()],
        signal: vec![None; closes.len()],
        histogram: vec![None; closes.len()],
    };
    if fast == 0 || slow == 0 || signal == 0 || closes.is_empty() {
        return none();
    }
    let (a, b) = match variant {
        MacdVariant::ClassicEma => (ema(closes, fast), ema(closes, slow)),
        MacdVariant::Sma => (sma(closes, fast), sma(closes, slow)),
        MacdVariant::ZeroLagDema => {
            let dema = |n| {
                let first = ema(closes, n);
                let mut values = Vec::new();
                let mut indexes = Vec::new();
                for (i, value) in first.iter().enumerate() {
                    if let Some(value) = value {
                        values.push(*value);
                        indexes.push(i);
                    }
                }
                let second = ema(&values, n);
                let mut result = vec![None; closes.len()];
                for (j, &i) in indexes.iter().enumerate() {
                    if let (Some(first), Some(second)) = (first[i], second[j]) {
                        let value = 2.0 * first - second;
                        if value.is_finite() {
                            result[i] = Some(value);
                        }
                    }
                }
                result
            };
            (dema(fast), dema(slow))
        }
    };
    let line: Vec<Option<f64>> = a
        .into_iter()
        .zip(b)
        .map(|(x, y)| x.zip(y).map(|(x, y)| x - y).filter(|v| v.is_finite()))
        .collect();
    // Signal averages only defined MACD values while retaining their original alignment.
    let mut dense = Vec::new();
    let mut indexes = Vec::new();
    for (i, value) in line.iter().enumerate() {
        if let Some(v) = value {
            dense.push(*v);
            indexes.push(i);
        }
    }
    let averaged = match variant {
        MacdVariant::Sma => sma(&dense, signal),
        _ => ema(&dense, signal),
    };
    let mut sig = vec![None; closes.len()];
    let mut hist = vec![None; closes.len()];
    for (j, &i) in indexes.iter().enumerate() {
        if let (Some(m), Some(s)) = (line[i], averaged[j]) {
            let h = m - s;
            if h.is_finite() {
                sig[i] = Some(s);
                hist[i] = Some(h);
            }
        }
    }
    MacdResult {
        macd: line,
        signal: sig,
        histogram: hist,
    }
}

/// Cumulative session VWAP using typical price `(h + l + c) / 3.0`, reset on
/// UTC day boundaries (`timestamp.div_euclid(86400)`).
///
/// `None` when the cumulative session volume is exactly `0.0` or the bar
/// fields are non-finite.
pub fn vwap(bars: &[OhlcvBar]) -> Vec<Option<f64>> {
    let mut out = vec![None; bars.len()];
    let mut day: Option<i64> = None;
    let mut cum_pv = 0.0;
    let mut cum_vol = 0.0;
    for (i, bar) in bars.iter().enumerate() {
        let d = bar.timestamp.div_euclid(86400);
        if day != Some(d) {
            day = Some(d);
            cum_pv = 0.0;
            cum_vol = 0.0;
        }
        let tp = (bar.high + bar.low + bar.close) / 3.0;
        if !(tp.is_finite() && bar.volume.is_finite()) {
            continue;
        }
        cum_pv += tp * bar.volume;
        cum_vol += bar.volume;
        if cum_vol != 0.0 {
            out[i] = Some(cum_pv / cum_vol);
        }
    }
    out
}

fn true_range(bars: &[OhlcvBar], i: usize) -> Option<f64> {
    let b = &bars[i];
    let prev_close = if i == 0 {
        None
    } else {
        Some(bars[i - 1].close)
    };
    let tr = match prev_close {
        None => b.high - b.low,
        Some(pc) => {
            if !(b.high.is_finite() && b.low.is_finite() && pc.is_finite()) {
                return None;
            }
            (b.high - b.low)
                .max((b.high - pc).abs())
                .max((pc - b.low).abs())
        }
    };
    if tr.is_finite() {
        tr.into()
    } else {
        None
    }
}

/// Wilder's Average True Range: seeded with the simple average of the first
/// `period` true ranges, then `((prev * (p - 1)) + tr) / p`.
pub fn atr(bars: &[OhlcvBar], period: usize) -> Vec<Option<f64>> {
    if period == 0 || bars.is_empty() {
        return vec![None; bars.len()];
    }
    let mut out = vec![None; bars.len()];
    if period > bars.len() {
        return out;
    }
    let mut trs = Vec::with_capacity(bars.len());
    for i in 0..bars.len() {
        match true_range(bars, i) {
            Some(tr) => trs.push(tr),
            None => return out,
        }
    }
    let seed: f64 = trs[..period].iter().sum::<f64>() / period as f64;
    out[period - 1] = Some(seed);
    let mut prev = seed;
    for i in period..bars.len() {
        prev = ((prev * (period as f64 - 1.0)) + trs[i]) / period as f64;
        out[i] = Some(prev);
    }
    out
}

/// Wilder's RSI in `0.0..=100.0`, seeded with average gain/loss over the
/// first `period` deltas. If `avg_loss == 0.0` and `avg_gain == 0.0` the
/// result is `50.0`; if `avg_loss == 0.0` it is `100.0`.
pub fn rsi(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    if period == 0 || closes.is_empty() {
        return vec![None; closes.len()];
    }
    let mut out = vec![None; closes.len()];
    if closes.len() <= period || !closes.iter().all(|v| v.is_finite()) {
        return out;
    }
    let mut gains = vec![0.0; closes.len() - 1];
    let mut losses = vec![0.0; closes.len() - 1];
    for i in 0..closes.len() - 1 {
        let d = closes[i + 1] - closes[i];
        gains[i] = d.max(0.0);
        losses[i] = (-d).max(0.0);
    }
    let seed_avg = |g: &dyn Fn(usize) -> f64| -> f64 {
        (0..period).map(g).sum::<f64>() / period as f64
    };
    let mut avg_gain = seed_avg(&|i| gains[i]);
    let mut avg_loss = seed_avg(&|i| losses[i]);
    let seed_rsi = rsi_from(&avg_gain, &avg_loss);
    out[period] = Some(seed_rsi);
    for i in period + 1..closes.len() {
        avg_gain = (avg_gain * (period as f64 - 1.0) + gains[i - 1]) / period as f64;
        avg_loss = (avg_loss * (period as f64 - 1.0) + losses[i - 1]) / period as f64;
        out[i] = Some(rsi_from(&avg_gain, &avg_loss));
    }
    out
}

fn rsi_from(avg_gain: &f64, avg_loss: &f64) -> f64 {
    if *avg_loss == 0.0 && *avg_gain == 0.0 {
        50.0
    } else if *avg_loss == 0.0 {
        100.0
    } else {
        let rs = avg_gain / avg_loss;
        100.0 - (100.0 / (1.0 + rs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bollinger_values_and_guards() {
        let b = bollinger(&[1.0, 2.0, 3.0], 2, 2.0);
        assert_eq!(b.middle, vec![None, Some(1.5), Some(2.5)]);
        assert_eq!(b.upper[1], Some(2.5));
        assert_eq!(b.lower[1], Some(0.5));
        assert!(bollinger(&[1.0], 0, 2.0).middle.iter().all(Option::is_none));
        assert!(bollinger(&[1.0], 2, 2.0).middle.iter().all(Option::is_none));
        assert!(bollinger(&[1.0], usize::MAX, 2.0)
            .middle
            .iter()
            .all(Option::is_none));
        assert!(bollinger(&[], 2, 2.0).middle.is_empty());
        assert!(bollinger(&[1.0, 2.0], 2, f64::NAN)
            .middle
            .iter()
            .all(Option::is_none));
    }

    #[test]
    fn macd_variants_are_aligned_and_guarded() {
        let values: Vec<f64> = (0..80)
            .map(|i| (i as f64 * 0.2).sin() + i as f64 * 0.1)
            .collect();
        let classic = macd(&values, 3, 8, 4, MacdVariant::ClassicEma);
        let zero_lag = macd(&values, 3, 8, 4, MacdVariant::ZeroLagDema);
        let simple = macd(&values, 3, 8, 4, MacdVariant::Sma);
        assert!(classic.macd.iter().any(Option::is_some));
        assert!(zero_lag.macd.iter().any(Option::is_some));
        assert!(simple.macd.iter().any(Option::is_some));
        assert_ne!(classic.macd, zero_lag.macd);
        assert_ne!(classic.macd, simple.macd);
        for variant in MacdVariant::ALL {
            let result = macd(&values, 3, 8, 4, *variant);
            assert_eq!(result.macd.len(), values.len());
            assert_eq!(result.signal.len(), values.len());
            assert_eq!(result.histogram.len(), values.len());
            assert!(
                result.macd.iter().any(Option::is_some),
                "{} MACD is all None",
                variant.label()
            );
            assert!(
                result.signal.iter().any(Option::is_some),
                "{} signal is all None",
                variant.label()
            );
            assert!(
                result.histogram.iter().any(Option::is_some),
                "{} histogram is all None",
                variant.label()
            );
            for i in 0..values.len() {
                if let (Some(m), Some(s), Some(h)) =
                    (result.macd[i], result.signal[i], result.histogram[i])
                {
                    assert!(m.is_finite() && s.is_finite() && h.is_finite());
                    assert!((h - (m - s)).abs() < 1e-12);
                }
            }
        }
        for (f, sl, si) in [(0, 3, 2), (2, 0, 2), (2, 3, 0), (usize::MAX, 3, 2)] {
            let r = macd(&values, f, sl, si, MacdVariant::ClassicEma);
            assert!(r.macd.iter().all(Option::is_none));
        }
    }

    fn bar(ts: i64, o: f64, h: f64, l: f64, c: f64, v: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: ts,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: v,
        }
    }

    // ---- SMA ----

    #[test]
    fn sma_exact_values() {
        let v = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let r = sma(&v, 3);
        assert_eq!(r, vec![None, None, Some(2.0), Some(3.0), Some(4.0)]);
        let r1 = sma(&v, 1);
        assert_eq!(
            r1,
            vec![Some(1.0), Some(2.0), Some(3.0), Some(4.0), Some(5.0)]
        );
        let r5 = sma(&v, 5);
        assert_eq!(r5[4], Some(3.0));
    }

    #[test]
    fn sma_period_zero_and_empty() {
        assert_eq!(sma(&[], 3), Vec::<Option<f64>>::new());
        assert_eq!(sma(&[1.0, 2.0], 0), vec![None, None]);
    }

    #[test]
    fn sma_period_longer_than_input() {
        assert_eq!(sma(&[1.0, 2.0], 5), vec![None, None]);
    }

    #[test]
    fn sma_non_finite_value() {
        let v = vec![1.0, f64::NAN, 3.0, 4.0];
        let r = sma(&v, 2);
        assert_eq!(r[1], None);
        assert_eq!(r[2], None);
        assert_eq!(r[3], Some(3.5));
        let inf = sma(&[1.0, f64::INFINITY], 2);
        assert_eq!(inf[1], None);
    }

    // ---- EMA ----

    #[test]
    fn ema_seeded_with_sma_then_exact() {
        // seed = (1+2+3)/3 = 2; mult = 2/4 = 0.5
        let v = vec![1.0, 2.0, 3.0, 5.0, 7.0];
        let r = ema(&v, 3);
        assert_eq!(r[2], Some(2.0));
        // next = 5*0.5 + 2*0.5 = 3.5
        assert_eq!(r[3], Some(3.5));
        // next = 7*0.5 + 3.5*0.5 = 5.25
        assert_eq!(r[4], Some(5.25));
        assert_eq!(r[0], None);
        assert_eq!(r[1], None);
    }

    #[test]
    fn ema_period_zero_empty_and_too_long() {
        assert_eq!(ema(&[1.0], 0), vec![None]);
        assert_eq!(ema(&[], 2), Vec::<Option<f64>>::new());
        assert_eq!(ema(&[1.0, 2.0], 3), vec![None, None]);
    }

    // ---- VWAP ----

    #[test]
    fn vwap_typical_price_weighted_average() {
        // day 0: ts 0 and ts 3600 (same UTC day)
        let bars = vec![
            bar(0, 10.0, 12.0, 9.0, 11.0, 100.0),     // tp = 32/3
            bar(3600, 11.0, 13.0, 10.0, 12.0, 200.0), // tp = 35/3
        ];
        let r = vwap(&bars);
        let expected0 = 32.0 / 3.0;
        let expected1 = ((32.0 / 3.0) * 100.0 + (35.0 / 3.0) * 200.0) / 300.0;
        assert!((r[0].unwrap() - expected0).abs() < 1e-12);
        assert!((r[1].unwrap() - expected1).abs() < 1e-12);
    }

    #[test]
    fn vwap_resets_on_utc_day_boundary() {
        let bars = vec![
            bar(0, 10.0, 12.0, 9.0, 11.0, 100.0),      // day 0
            bar(86400, 20.0, 22.0, 19.0, 21.0, 100.0), // day 1
        ];
        let r = vwap(&bars);
        // reset: day-1 bar alone -> tp = (22+19+21)/3 = 20.666...
        assert!((r[1].unwrap() - (62.0 / 3.0)).abs() < 1e-12);
    }

    #[test]
    fn vwap_zero_volume_gives_none() {
        let bars = vec![bar(0, 10.0, 12.0, 9.0, 11.0, 0.0)];
        assert_eq!(vwap(&bars), vec![None]);
        assert_eq!(vwap(&[]), Vec::<Option<f64>>::new());
    }

    // ---- ATR ----

    #[test]
    fn atr_true_range_with_gap_and_wilder_smoothing() {
        // bar0: no prev close -> TR = h - l = 12 - 8 = 4
        // bar1: prev close 11, h=15 l=9 -> max(6, |15-11|=4, |11-9|=2) = 6
        // bar2 gap down: prev close 13, h=14 l=7 -> max(7, |14-13|=1, |13-7|=6) = 7
        let bars = vec![
            bar(0, 10.0, 12.0, 8.0, 11.0, 100.0),
            bar(1, 11.0, 15.0, 9.0, 13.0, 100.0),
            bar(2, 12.0, 14.0, 7.0, 8.0, 100.0),
        ];
        let r = atr(&bars, 2);
        assert_eq!(r[0], None);
        // seed = (4 + 6)/2 = 5
        assert_eq!(r[1], Some(5.0));
        // wilder: ((5 * 1) + 7)/2 = 6
        assert_eq!(r[2], Some(6.0));
    }

    #[test]
    fn atr_period_zero_empty_and_too_long() {
        let bars = vec![bar(0, 10.0, 12.0, 8.0, 11.0, 1.0)];
        assert_eq!(atr(&bars, 0), vec![None]);
        assert_eq!(atr(&[], 2), Vec::<Option<f64>>::new());
        assert_eq!(atr(&bars, 3), vec![None]);
    }

    // ---- RSI ----

    #[test]
    fn rsi_textbook_wilder_values() {
        // Classic Wilder 14-period example, truncated to period 4 for brevity.
        let closes = vec![44.0, 44.34, 40.84, 41.24, 42.04, 41.04];
        let r = rsi(&closes, 4);
        assert_eq!(r[0], None);
        assert_eq!(r[1], None);
        assert_eq!(r[2], None);
        // first seed over deltas [0.34, -3.5, 0.40, 0.80]:
        // avg_gain = (0.34+0.40+0.80)/4 = 0.385, avg_loss = 3.5/4 = 0.875
        // RS = 0.385/0.875; RSI = 100 - 100/(1+RS) = 30.52...
        let rs = 0.385 / 0.875;
        let expected = 100.0 - (100.0 / (1.0 + rs));
        assert!((r[4 - 1 + 1].unwrap() - expected).abs() < 1e-9); // index 4
        assert!(r[5].is_some());
    }

    #[test]
    fn rsi_all_up_is_100() {
        let closes = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let r = rsi(&closes, 3);
        assert_eq!(r[3], Some(100.0));
        assert_eq!(r[4], Some(100.0));
    }

    #[test]
    fn rsi_all_down_is_zero() {
        let closes = vec![5.0, 4.0, 3.0, 2.0, 1.0];
        let r = rsi(&closes, 3);
        assert_eq!(r[3], Some(0.0));
        assert_eq!(r[4], Some(0.0));
    }

    #[test]
    fn rsi_flat_is_50() {
        let closes = vec![7.0; 6];
        let r = rsi(&closes, 3);
        assert_eq!(r[3], Some(50.0));
        assert_eq!(r[5], Some(50.0));
    }

    #[test]
    fn rsi_period_zero_short_and_empty() {
        assert_eq!(rsi(&[1.0, 2.0], 0), vec![None, None]);
        assert_eq!(rsi(&[], 2), Vec::<Option<f64>>::new());
        // period needs period+1 closes
        assert_eq!(rsi(&[1.0, 2.0], 2), vec![None, None]);
        assert_eq!(rsi(&[1.0, 2.0, 3.0], 2), vec![None, None, Some(100.0)]);
    }

    #[test]
    fn rsi_period_usize_max_does_not_overflow() {
        // Regression: `period + 1` used to overflow when period == usize::MAX.
        let r = rsi(&[1.0, 2.0], usize::MAX);
        assert_eq!(r, vec![None, None]);
    }

    #[test]
    fn rsi_non_finite_input() {
        let closes = vec![1.0, f64::NAN, 3.0, 4.0, 5.0];
        let r = rsi(&closes, 3);
        assert!(r.iter().all(|x| x.is_none()));
    }
}
