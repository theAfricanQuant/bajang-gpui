//! MACD-V (Volatility-Normalized MACD) — Alex Spiroglou (2022), SSRN 4099617.
//!
//! Pure, std-only, strictly causal implementation returning 1:1 bar-aligned
//! series plus Spiroglou's 7-stage Momentum Lifecycle with strict `Ranging`
//! persistence.

use crate::indicators::{atr, ema, OhlcvBar};

/// Configuration parameters for MACD-V.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacdVConfig {
    pub fast_len: usize,
    pub slow_len: usize,
    pub atr_len: usize,
    pub sig_len: usize,
    pub range_bars: usize,
    pub overbought: f64,
    pub up_bound: f64,
    pub dn_bound: f64,
    pub oversold: f64,
    pub hist_extreme: f64,
}

impl Default for MacdVConfig {
    fn default() -> Self {
        Self {
            fast_len: 12,
            slow_len: 26,
            atr_len: 26,
            sig_len: 9,
            range_bars: 20,
            overbought: 150.0,
            up_bound: 50.0,
            dn_bound: -50.0,
            oversold: -150.0,
            hist_extreme: 40.0,
        }
    }
}

/// 4-color histogram momentum state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistState {
    UpStrong,
    UpFading,
    DownStrong,
    DownFading,
}

/// Spiroglou's 7-stage Momentum Lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacdVStage {
    Overbought,
    Rallying,
    Retracing,
    Ranging,
    Rebounding,
    Reversing,
    Oversold,
}

impl MacdVStage {
    pub fn is_up_leg(self) -> bool {
        matches!(self, Self::Rebounding | Self::Rallying | Self::Overbought)
    }

    pub fn is_down_leg(self) -> bool {
        matches!(self, Self::Oversold | Self::Reversing | Self::Retracing)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Overbought => "Overbought",
            Self::Rallying => "Rallying",
            Self::Retracing => "Retracing",
            Self::Ranging => "Ranging",
            Self::Rebounding => "Rebounding",
            Self::Reversing => "Reversing",
            Self::Oversold => "Oversold",
        }
    }

    /// Zone depth for background tint intensity (`0` = neutral, `1` = mid, `2` = extreme).
    pub fn depth(self) -> u8 {
        match self {
            Self::Ranging => 0,
            Self::Rallying | Self::Retracing | Self::Rebounding | Self::Reversing => 1,
            Self::Overbought | Self::Oversold => 2,
        }
    }
}

/// Current snapshot values for the pane header strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacdVSummary {
    pub macdv: Option<f64>,
    pub signal: Option<f64>,
    pub hist: Option<f64>,
    pub stage: MacdVStage,
}

/// Full bar-aligned MACD-V calculation output.
#[derive(Debug, Clone, PartialEq)]
pub struct MacdVSeries {
    pub config: MacdVConfig,
    pub macdv: Vec<Option<f64>>,
    pub signal: Vec<Option<f64>>,
    pub hist: Vec<Option<f64>>,
    pub hist_state: Vec<Option<HistState>>,
    pub cross_up: Vec<bool>,
    pub cross_down: Vec<bool>,
    pub stage: Vec<Option<MacdVStage>>,
}

impl MacdVSeries {
    pub fn len(&self) -> usize {
        self.macdv.len()
    }

    pub fn is_empty(&self) -> bool {
        self.macdv.is_empty()
    }

    /// Latest available summary values for UI header display.
    pub fn latest_summary(&self) -> MacdVSummary {
        MacdVSummary {
            macdv: self.macdv.iter().rev().find_map(|v| *v),
            signal: self.signal.iter().rev().find_map(|v| *v),
            hist: self.hist.iter().rev().find_map(|v| *v),
            stage: self
                .stage
                .iter()
                .rev()
                .find_map(|s| *s)
                .unwrap_or(MacdVStage::Ranging),
        }
    }
}

fn raw_stage(macdv: f64, signal: f64, cfg: &MacdVConfig) -> MacdVStage {
    if macdv >= cfg.overbought {
        MacdVStage::Overbought
    } else if macdv >= cfg.up_bound {
        if macdv >= signal {
            MacdVStage::Rallying
        } else {
            MacdVStage::Retracing
        }
    } else if macdv > cfg.dn_bound {
        MacdVStage::Ranging
    } else if macdv > cfg.oversold {
        if macdv >= signal {
            MacdVStage::Rebounding
        } else {
            MacdVStage::Reversing
        }
    } else {
        MacdVStage::Oversold
    }
}

fn classify_hist_state(hist: f64, prev_hist: f64) -> HistState {
    if hist > 0.0 {
        if hist > prev_hist {
            HistState::UpStrong
        } else {
            HistState::UpFading
        }
    } else if hist <= prev_hist {
        HistState::DownStrong
    } else {
        HistState::DownFading
    }
}

/// Strictly causal MACD-V computation from OHLCV bars and `MacdVConfig`.
pub fn compute_macdv(bars: &[OhlcvBar], cfg: MacdVConfig) -> MacdVSeries {
    let n = bars.len();
    let empty = || MacdVSeries {
        config: cfg,
        macdv: vec![None; n],
        signal: vec![None; n],
        hist: vec![None; n],
        hist_state: vec![None; n],
        cross_up: vec![false; n],
        cross_down: vec![false; n],
        stage: vec![None; n],
    };

    if n == 0 || cfg.fast_len == 0 || cfg.slow_len == 0 || cfg.atr_len == 0 || cfg.sig_len == 0 {
        return empty();
    }

    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let ema_fast = ema(&closes, cfg.fast_len);
    let ema_slow = ema(&closes, cfg.slow_len);
    let atr_vals = atr(bars, cfg.atr_len);

    let mut macdv = vec![None; n];
    let mut dense = Vec::with_capacity(n);
    let mut dense_idx = Vec::with_capacity(n);

    for i in 0..n {
        if let (Some(ef), Some(es), Some(a)) = (ema_fast[i], ema_slow[i], atr_vals[i]) {
            let val = if a > 0.0 && a.is_finite() {
                let raw = (ef - es) / a * 100.0;
                if raw.is_finite() {
                    raw
                } else {
                    0.0
                }
            } else {
                0.0
            };
            macdv[i] = Some(val);
            dense.push(val);
            dense_idx.push(i);
        }
    }

    let sig_dense = ema(&dense, cfg.sig_len);
    let mut signal = vec![None; n];
    let mut hist = vec![None; n];
    for (j, &i) in dense_idx.iter().enumerate() {
        if let (Some(m), Some(s)) = (macdv[i], sig_dense[j]) {
            let h = m - s;
            if s.is_finite() && h.is_finite() {
                signal[i] = Some(s);
                hist[i] = Some(h);
            }
        }
    }

    let mut hist_state = vec![None; n];
    let mut cross_up = vec![false; n];
    let mut cross_down = vec![false; n];
    let mut prev_hist: Option<f64> = None;
    let mut prev_pair: Option<(f64, f64)> = None;

    for i in 0..n {
        if let Some(h) = hist[i] {
            let ph = prev_hist.unwrap_or(0.0);
            hist_state[i] = Some(classify_hist_state(h, ph));
            prev_hist = Some(h);
        }
        if let (Some(m), Some(s)) = (macdv[i], signal[i]) {
            if let Some((pm, ps)) = prev_pair {
                cross_up[i] = pm <= ps && m > s;
                cross_down[i] = pm >= ps && m < s;
            }
            prev_pair = Some((m, s));
        }
    }

    let stage = compute_stages(&macdv, &signal, &cfg);

    MacdVSeries {
        config: cfg,
        macdv,
        signal,
        hist,
        hist_state,
        cross_up,
        cross_down,
        stage,
    }
}

/// Strictly causal 7-stage lifecycle classifier with `Ranging` persistence.
fn compute_stages(
    macdv: &[Option<f64>],
    signal: &[Option<f64>],
    cfg: &MacdVConfig,
) -> Vec<Option<MacdVStage>> {
    let n = macdv.len();
    let mut out = vec![None; n];
    let mut committed = MacdVStage::Ranging;
    let mut range_count: usize = 0;

    for i in 0..n {
        let (Some(m), Some(s)) = (macdv[i], signal[i]) else {
            continue;
        };
        let in_range_band = m > cfg.dn_bound && m < cfg.up_bound;
        if in_range_band {
            range_count += 1;
            if range_count >= cfg.range_bars {
                committed = MacdVStage::Ranging;
            }
        } else {
            range_count = 0;
            committed = raw_stage(m, s, cfg);
        }
        out[i] = Some(committed);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_bar(ts: i64, price: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: ts,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 100.0,
        }
    }

    #[test]
    fn atr_zero_yields_zero_without_nan_or_inf() {
        let bars: Vec<OhlcvBar> = (0..60).map(|i| flat_bar(i * 300, 100.0)).collect();
        let cfg = MacdVConfig::default();
        let res = compute_macdv(&bars, cfg);
        assert_eq!(res.len(), bars.len());
        let defined: Vec<f64> = res.macdv.iter().flatten().copied().collect();
        assert!(!defined.is_empty());
        for v in defined {
            assert_eq!(v, 0.0);
            assert!(v.is_finite());
        }
        for s in res.signal.iter().flatten() {
            assert_eq!(*s, 0.0);
            assert!(s.is_finite());
        }
        for h in res.hist.iter().flatten() {
            assert_eq!(*h, 0.0);
            assert!(h.is_finite());
        }
    }

    #[test]
    fn all_seven_lifecycle_stages_classified_accurately() {
        let cfg = MacdVConfig {
            range_bars: 1,
            ..MacdVConfig::default()
        };
        assert_eq!(raw_stage(160.0, 140.0, &cfg), MacdVStage::Overbought);
        assert_eq!(raw_stage(150.0, 160.0, &cfg), MacdVStage::Overbought);
        assert_eq!(raw_stage(100.0, 80.0, &cfg), MacdVStage::Rallying);
        assert_eq!(raw_stage(100.0, 120.0, &cfg), MacdVStage::Retracing);
        assert_eq!(raw_stage(10.0, 0.0, &cfg), MacdVStage::Ranging);
        assert_eq!(raw_stage(-10.0, 0.0, &cfg), MacdVStage::Ranging);
        assert_eq!(raw_stage(-100.0, -120.0, &cfg), MacdVStage::Rebounding);
        assert_eq!(raw_stage(-100.0, -80.0, &cfg), MacdVStage::Reversing);
        assert_eq!(raw_stage(-150.0, -120.0, &cfg), MacdVStage::Oversold);
        assert_eq!(raw_stage(-180.0, -200.0, &cfg), MacdVStage::Oversold);

        assert!(MacdVStage::Rebounding.is_up_leg());
        assert!(MacdVStage::Rallying.is_up_leg());
        assert!(MacdVStage::Overbought.is_up_leg());
        assert!(!MacdVStage::Ranging.is_up_leg());

        assert!(MacdVStage::Oversold.is_down_leg());
        assert!(MacdVStage::Reversing.is_down_leg());
        assert!(MacdVStage::Retracing.is_down_leg());
        assert!(!MacdVStage::Ranging.is_down_leg());

        assert_eq!(MacdVStage::Ranging.depth(), 0);
        assert_eq!(MacdVStage::Rallying.depth(), 1);
        assert_eq!(MacdVStage::Retracing.depth(), 1);
        assert_eq!(MacdVStage::Rebounding.depth(), 1);
        assert_eq!(MacdVStage::Reversing.depth(), 1);
        assert_eq!(MacdVStage::Overbought.depth(), 2);
        assert_eq!(MacdVStage::Oversold.depth(), 2);
    }

    #[test]
    fn ranging_persistence_holds_prior_stage_for_twenty_bars() {
        let cfg = MacdVConfig::default(); // range_bars = 20
        let mut macdv: Vec<Option<f64>> = vec![Some(100.0)]; // Rallying
        let mut signal: Vec<Option<f64>> = vec![Some(80.0)];
        for _ in 0..20 {
            macdv.push(Some(10.0));
            signal.push(Some(5.0));
        }
        let stages = compute_stages(&macdv, &signal, &cfg);
        assert_eq!(stages[0], Some(MacdVStage::Rallying));
        // Bars 1..=19 (19 consecutive bars in (-50, +50)) must hold Rallying
        for (i, st) in stages.iter().enumerate().take(20).skip(1) {
            assert_eq!(
                *st,
                Some(MacdVStage::Rallying),
                "bar {i} should hold prior stage Rallying"
            );
        }
        // Bar 20 (20th consecutive bar in (-50, +50)) confirms Ranging
        assert_eq!(stages[20], Some(MacdVStage::Ranging));
    }

    #[test]
    fn hist_state_four_colors_and_signal_crosses() {
        assert_eq!(classify_hist_state(5.0, 2.0), HistState::UpStrong);
        assert_eq!(classify_hist_state(5.0, 5.0), HistState::UpFading);
        assert_eq!(classify_hist_state(3.0, 5.0), HistState::UpFading);
        assert_eq!(classify_hist_state(-5.0, -2.0), HistState::DownStrong);
        assert_eq!(classify_hist_state(-5.0, -5.0), HistState::DownStrong);
        assert_eq!(classify_hist_state(-2.0, -5.0), HistState::DownFading);
        assert_eq!(classify_hist_state(0.0, -1.0), HistState::DownFading);

        // Build a synthetic oscillating series to verify cross detection flags
        let bars: Vec<OhlcvBar> = (0..180)
            .map(|i| {
                let close = 100.0 + (i as f64 * 0.22).sin() * 8.0;
                OhlcvBar {
                    timestamp: i * 300,
                    open: close - 0.3,
                    high: close + 1.0,
                    low: close - 1.0,
                    close,
                    volume: 100.0,
                }
            })
            .collect();
        let res = compute_macdv(&bars, MacdVConfig::default());
        assert!(res.cross_up.iter().any(|&c| c));
        assert!(res.cross_down.iter().any(|&c| c));
        for i in 1..bars.len() {
            if let (Some(pm), Some(ps), Some(m), Some(s)) = (
                res.macdv[i - 1],
                res.signal[i - 1],
                res.macdv[i],
                res.signal[i],
            ) {
                assert_eq!(res.cross_up[i], pm <= ps && m > s);
                assert_eq!(res.cross_down[i], pm >= ps && m < s);
            }
        }
    }

    #[test]
    fn guards_empty_and_zero_lengths() {
        let bars = vec![flat_bar(0, 100.0)];
        assert!(compute_macdv(&[], MacdVConfig::default()).is_empty());
        let zero_cfg = MacdVConfig {
            fast_len: 0,
            ..MacdVConfig::default()
        };
        assert!(compute_macdv(&bars, zero_cfg)
            .macdv
            .iter()
            .all(Option::is_none));
    }
}
