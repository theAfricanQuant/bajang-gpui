//! Session-anchored VWAP with ±1σ / ±2σ envelope bands and equal-weighted TWAP fallback.
//!
//! Strictly causal: each bar only depends on bars at or before its index within
//! the same session. Reuses the DST-aware UTC session helpers from `sessions`.

use serde::{Deserialize, Serialize};

use crate::indicators::OhlcvBar;
use crate::sessions::{is_fx_symbol, session_pair_bounds_utc, SessionPair};

const DAY: i64 = 86_400;

/// Anchor session where cumulative VWAP/TWAP resets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum VwapAnchor {
    /// Picks `LondonOpen` for FX and European indices, `NyOpen` otherwise.
    #[default]
    Auto,
    NyOpen,
    LondonOpen,
    AsianOpen,
    UtcMidnight,
}

impl VwapAnchor {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::NyOpen,
        Self::LondonOpen,
        Self::AsianOpen,
        Self::UtcMidnight,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::NyOpen => "NY",
            Self::LondonOpen => "London",
            Self::AsianOpen => "Asian",
            Self::UtcMidnight => "UTC",
        }
    }

    /// Resolves `Auto` to a concrete session anchor for `ticker`.
    pub fn resolve(self, ticker: &str) -> Self {
        match self {
            Self::Auto => default_vwap_anchor(ticker),
            other => other,
        }
    }
}

/// Smart default VWAP anchor for a given symbol.
///
/// - **`LondonOpen`** for Forex pairs (`EURUSD`, `GBPUSD`, `GBPJPY`, `USDJPY`, ...)
///   and European indices (`DE40`, `DAX`, `UK100`, `FTSE`).
/// - **`NyOpen`** for CFDs / US indices / stocks / Gold / DXY / unknown tickers.
pub fn default_vwap_anchor(ticker: &str) -> VwapAnchor {
    let symbol = ticker.to_ascii_uppercase();
    let trimmed = symbol.trim();
    if matches!(
        trimmed,
        "EURUSD" | "GBPUSD" | "GBPJPY" | "USDJPY" | "DE40" | "DAX" | "UK100" | "FTSE"
    ) || is_fx_symbol(trimmed)
    {
        VwapAnchor::LondonOpen
    } else {
        VwapAnchor::NyOpen
    }
}

/// Returns the UTC timestamp of the session open containing `ts_utc`.
pub fn session_start_utc(anchor: VwapAnchor, ts_utc: i64, ticker: &str) -> i64 {
    let resolved = anchor.resolve(ticker);
    let date = ts_utc.div_euclid(DAY);
    let open_for_date = |d: i64| -> i64 {
        match resolved {
            VwapAnchor::NyOpen => session_pair_bounds_utc(SessionPair::NySession, d).0,
            VwapAnchor::LondonOpen => session_pair_bounds_utc(SessionPair::LondonSession, d).0,
            VwapAnchor::AsianOpen => session_pair_bounds_utc(SessionPair::AsianSession, d).0,
            VwapAnchor::UtcMidnight | VwapAnchor::Auto => d * DAY,
        }
    };
    let today_open = open_for_date(date);
    if ts_utc >= today_open {
        today_open
    } else {
        open_for_date(date - 1)
    }
}

/// Session VWAP / TWAP and ±1σ / ±2σ envelope band series aligned 1:1 with input bars.
#[derive(Debug, Clone, PartialEq)]
pub struct VwapResult {
    pub anchor: VwapAnchor,
    pub vwap: Vec<Option<f64>>,
    pub upper_1: Vec<Option<f64>>,
    pub lower_1: Vec<Option<f64>>,
    pub upper_2: Vec<Option<f64>>,
    pub lower_2: Vec<Option<f64>>,
    /// True if any emitted bar fell back to equal-weighted TWAP (zero cumulative volume).
    pub is_twap_fallback: bool,
    /// Per-bar flag: true if that bar used equal-weighted TWAP rather than volume weighting.
    pub bar_is_twap: Vec<bool>,
    /// Per-bar session start UTC timestamp; renderers break lines when this changes.
    pub session_keys: Vec<Option<i64>>,
}

#[derive(Default)]
struct WeightedStats {
    sum_w: f64,
    mean: f64,
    m2: f64,
}

impl WeightedStats {
    fn push(&mut self, value: f64, weight: f64) {
        if !(value.is_finite() && weight.is_finite() && weight > 0.0) {
            return;
        }
        self.sum_w += weight;
        let delta = value - self.mean;
        self.mean += (weight / self.sum_w) * delta;
        let delta2 = value - self.mean;
        self.m2 += weight * delta * delta2;
    }

    fn mean_and_std(&self) -> Option<(f64, f64)> {
        if self.sum_w <= 0.0 || !self.mean.is_finite() {
            return None;
        }
        let variance = (self.m2 / self.sum_w).max(0.0);
        let sigma = variance.sqrt();
        if sigma.is_finite() {
            Some((self.mean, sigma))
        } else {
            None
        }
    }
}

/// Computes strictly causal session-anchored VWAP (or equal-weighted TWAP fallback
/// when cumulative session volume is zero) along with ±1σ / ±2σ envelope bands.
pub fn compute_session_vwap(bars: &[OhlcvBar], anchor: VwapAnchor, ticker: &str) -> VwapResult {
    let resolved = anchor.resolve(ticker);
    let len = bars.len();
    let mut vwap = vec![None; len];
    let mut upper_1 = vec![None; len];
    let mut lower_1 = vec![None; len];
    let mut upper_2 = vec![None; len];
    let mut lower_2 = vec![None; len];
    let mut bar_is_twap = vec![false; len];
    let mut session_keys = vec![None; len];
    let mut any_twap = false;

    let mut current_session: Option<i64> = None;
    let mut weighted = WeightedStats::default();
    let mut equal = WeightedStats::default();

    for (i, bar) in bars.iter().enumerate() {
        let session_key = session_start_utc(resolved, bar.timestamp, ticker);
        if current_session != Some(session_key) {
            current_session = Some(session_key);
            weighted = WeightedStats::default();
            equal = WeightedStats::default();
        }
        session_keys[i] = Some(session_key);

        if !(bar.high.is_finite() && bar.low.is_finite() && bar.close.is_finite()) {
            continue;
        }
        let tp = (bar.high + bar.low + bar.close) / 3.0;
        if !tp.is_finite() {
            continue;
        }

        let vol = if bar.volume.is_finite() && bar.volume > 0.0 {
            bar.volume
        } else {
            0.0
        };
        if vol > 0.0 {
            weighted.push(tp, vol);
        }
        equal.push(tp, 1.0);

        let (mean, sigma, is_twap) = if let Some((m, s)) = weighted.mean_and_std() {
            (m, s, false)
        } else if let Some((m, s)) = equal.mean_and_std() {
            any_twap = true;
            (m, s, true)
        } else {
            continue;
        };

        let u1 = mean + sigma;
        let l1 = mean - sigma;
        let u2 = mean + 2.0 * sigma;
        let l2 = mean - 2.0 * sigma;
        if u1.is_finite() && l1.is_finite() && u2.is_finite() && l2.is_finite() {
            vwap[i] = Some(mean);
            upper_1[i] = Some(u1);
            lower_1[i] = Some(l1);
            upper_2[i] = Some(u2);
            lower_2[i] = Some(l2);
            bar_is_twap[i] = is_twap;
        }
    }

    VwapResult {
        anchor: resolved,
        vwap,
        upper_1,
        lower_1,
        upper_2,
        lower_2,
        is_twap_fallback: any_twap,
        bar_is_twap,
        session_keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(timestamp: i64, high: f64, low: f64, close: f64, volume: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp,
            open: close,
            high,
            low,
            close,
            volume,
        }
    }

    #[test]
    fn default_anchor_matches_asset_class() {
        assert_eq!(default_vwap_anchor("EURUSD"), VwapAnchor::LondonOpen);
        assert_eq!(default_vwap_anchor("GBPUSD"), VwapAnchor::LondonOpen);
        assert_eq!(default_vwap_anchor("GBPJPY"), VwapAnchor::LondonOpen);
        assert_eq!(default_vwap_anchor("USDJPY"), VwapAnchor::LondonOpen);
        assert_eq!(default_vwap_anchor("DE40"), VwapAnchor::LondonOpen);
        assert_eq!(default_vwap_anchor("UK100"), VwapAnchor::LondonOpen);

        assert_eq!(default_vwap_anchor("US500"), VwapAnchor::NyOpen);
        assert_eq!(default_vwap_anchor("US30"), VwapAnchor::NyOpen);
        assert_eq!(default_vwap_anchor("JP225"), VwapAnchor::NyOpen);
        assert_eq!(default_vwap_anchor("XAUUSD"), VwapAnchor::NyOpen);
        assert_eq!(default_vwap_anchor("DXY"), VwapAnchor::NyOpen);
        assert_eq!(default_vwap_anchor("AAPL"), VwapAnchor::NyOpen);
    }

    #[test]
    fn vwap_and_envelope_match_hand_computed_values() {
        // Two bars inside the same UTC day (after 00:00 UTC).
        let bars = vec![
            bar(3600, 12.0, 6.0, 9.0, 100.0),  // tp = 9.0, v = 100
            bar(3900, 15.0, 9.0, 12.0, 300.0), // tp = 12.0, v = 300
        ];
        let res = compute_session_vwap(&bars, VwapAnchor::UtcMidnight, "US500");
        assert!(!res.is_twap_fallback);
        assert_eq!(res.bar_is_twap, vec![false, false]);

        // Bar 0: vwap = 9.0, sigma = 0.0
        assert!((res.vwap[0].unwrap() - 9.0).abs() < 1e-9);
        assert!((res.upper_1[0].unwrap() - 9.0).abs() < 1e-9);
        assert!((res.lower_2[0].unwrap() - 9.0).abs() < 1e-9);

        // Bar 1: vwap = (9*100 + 12*300)/400 = 11.25
        // var = (100*(9-11.25)^2 + 300*(12-11.25)^2)/400 = (506.25 + 168.75)/400 = 1.6875
        // sigma = sqrt(1.6875)
        let expected_mean = 11.25;
        let expected_sigma = 1.6875_f64.sqrt();
        assert!((res.vwap[1].unwrap() - expected_mean).abs() < 1e-9);
        assert!((res.upper_1[1].unwrap() - (expected_mean + expected_sigma)).abs() < 1e-9);
        assert!((res.lower_1[1].unwrap() - (expected_mean - expected_sigma)).abs() < 1e-9);
        assert!((res.upper_2[1].unwrap() - (expected_mean + 2.0 * expected_sigma)).abs() < 1e-9);
        assert!((res.lower_2[1].unwrap() - (expected_mean - 2.0 * expected_sigma)).abs() < 1e-9);
    }

    #[test]
    fn vwap_falls_back_to_twap_when_volume_is_zero() {
        let bars = vec![
            bar(3600, 12.0, 6.0, 9.0, 0.0),  // tp = 9.0
            bar(3900, 18.0, 12.0, 15.0, 0.0), // tp = 15.0
        ];
        let res = compute_session_vwap(&bars, VwapAnchor::UtcMidnight, "XAUUSD");
        assert!(res.is_twap_fallback);
        assert_eq!(res.bar_is_twap, vec![true, true]);
        // mean = (9 + 15)/2 = 12.0, sigma = 3.0
        assert!((res.vwap[1].unwrap() - 12.0).abs() < 1e-9);
        assert!((res.upper_1[1].unwrap() - 15.0).abs() < 1e-9);
        assert!((res.lower_1[1].unwrap() - 9.0).abs() < 1e-9);
        assert!((res.upper_2[1].unwrap() - 18.0).abs() < 1e-9);
        assert!((res.lower_2[1].unwrap() - 6.0).abs() < 1e-9);
        assert!(res.vwap.iter().all(|v| v.is_some_and(f64::is_finite)));
    }

    #[test]
    fn vwap_resets_at_session_boundary() {
        let d0_late = 20 * 3600;
        let d1_early = DAY + 3600;
        let bars = vec![
            bar(d0_late, 100.0, 100.0, 100.0, 50.0),
            bar(d1_early, 200.0, 200.0, 200.0, 10.0),
        ];
        let res = compute_session_vwap(&bars, VwapAnchor::UtcMidnight, "US500");
        assert_ne!(res.session_keys[0], res.session_keys[1]);
        assert!((res.vwap[0].unwrap() - 100.0).abs() < 1e-9);
        assert!((res.vwap[1].unwrap() - 200.0).abs() < 1e-9);
    }

    #[test]
    fn vwap_handles_empty_input() {
        let res = compute_session_vwap(&[], VwapAnchor::Auto, "EURUSD");
        assert_eq!(res.anchor, VwapAnchor::LondonOpen);
        assert!(res.vwap.is_empty());
        assert!(!res.is_twap_fallback);
    }
}
