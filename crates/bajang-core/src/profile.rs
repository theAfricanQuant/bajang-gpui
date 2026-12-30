//! Volume Profile with automatic price-only TPO (Time-Price Opportunity) fallback.
//!
//! When total volume across the input bars is positive, volume is distributed
//! proportionally across price bins touched by each bar's `[low, high]`. When
//! total volume is zero (e.g. Fortress M5 `V 0` feeds), the profile cleanly
//! falls back to counting bar touches per price bin (`ProfileMode::Tpo`).

use crate::indicators::OhlcvBar;

/// Weighting mode selected for a computed profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileMode {
    /// Bars had positive volume; bins accumulate volume.
    Volume,
    /// Bars had zero total volume; bins count Time-Price Opportunity touches.
    Tpo,
}

impl ProfileMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Volume => "VP",
            Self::Tpo => "TPO (no vol)",
        }
    }
}

/// One horizontal price bucket inside a profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileBin {
    pub low: f64,
    pub high: f64,
    pub mid: f64,
    pub weight: f64,
    pub in_value_area: bool,
}

/// Computed histogram with Point of Control (POC) and 70% Value Area (VAH/VAL).
#[derive(Debug, Clone, PartialEq)]
pub struct VolumeProfile {
    pub mode: ProfileMode,
    pub min_price: f64,
    pub max_price: f64,
    pub bins: Vec<ProfileBin>,
    pub total_weight: f64,
    pub max_bin_weight: f64,
    pub poc_idx: usize,
    pub poc: f64,
    pub vah: f64,
    pub val: f64,
}

/// Computes a volume profile (or automatic TPO fallback when volume is zero)
/// over `bars` across `num_bins` evenly spaced price buckets.
pub fn compute_volume_profile(bars: &[OhlcvBar], num_bins: usize) -> Option<VolumeProfile> {
    if bars.is_empty() || num_bins == 0 {
        return None;
    }

    let mut min_price = f64::INFINITY;
    let mut max_price = f64::NEG_INFINITY;
    let mut total_vol = 0.0_f64;
    let mut valid_count = 0usize;

    for bar in bars {
        if !(bar.low.is_finite() && bar.high.is_finite()) {
            continue;
        }
        let lo = bar.low.min(bar.high);
        let hi = bar.low.max(bar.high);
        min_price = min_price.min(lo);
        max_price = max_price.max(hi);
        if bar.volume.is_finite() && bar.volume > 0.0 {
            total_vol += bar.volume;
        }
        valid_count += 1;
    }

    if valid_count == 0 || !min_price.is_finite() || !max_price.is_finite() {
        return None;
    }

    let mode = if total_vol > 0.0 {
        ProfileMode::Volume
    } else {
        ProfileMode::Tpo
    };

    let range = max_price - min_price;
    if range <= f64::EPSILON {
        let weight = match mode {
            ProfileMode::Volume => total_vol,
            ProfileMode::Tpo => valid_count as f64,
        };
        let bin = ProfileBin {
            low: min_price,
            high: max_price,
            mid: min_price,
            weight,
            in_value_area: true,
        };
        return Some(VolumeProfile {
            mode,
            min_price,
            max_price,
            bins: vec![bin],
            total_weight: weight,
            max_bin_weight: weight,
            poc_idx: 0,
            poc: min_price,
            vah: max_price,
            val: min_price,
        });
    }

    let bin_size = range / num_bins as f64;
    let mut bins: Vec<ProfileBin> = (0..num_bins)
        .map(|i| {
            let low = min_price + i as f64 * bin_size;
            let high = if i + 1 == num_bins {
                max_price
            } else {
                low + bin_size
            };
            ProfileBin {
                low,
                high,
                mid: 0.5 * (low + high),
                weight: 0.0,
                in_value_area: false,
            }
        })
        .collect();

    for bar in bars {
        if !(bar.low.is_finite() && bar.high.is_finite()) {
            continue;
        }
        let lo = bar.low.min(bar.high);
        let hi = bar.low.max(bar.high);
        let first = (((lo - min_price) / bin_size).floor() as isize).clamp(0, num_bins as isize - 1)
            as usize;
        let last = (((hi - min_price) / bin_size).floor() as isize).clamp(0, num_bins as isize - 1)
            as usize;

        match mode {
            ProfileMode::Volume => {
                let vol = if bar.volume.is_finite() && bar.volume > 0.0 {
                    bar.volume
                } else {
                    0.0
                };
                if vol <= 0.0 {
                    continue;
                }
                let span = hi - lo;
                if span <= f64::EPSILON {
                    bins[first].weight += vol;
                } else {
                    for bin in &mut bins[first..=last] {
                        let overlap = (hi.min(bin.high) - lo.max(bin.low)).max(0.0);
                        if overlap > 0.0 {
                            bin.weight += vol * (overlap / span);
                        }
                    }
                }
            }
            ProfileMode::Tpo => {
                for bin in &mut bins[first..=last] {
                    bin.weight += 1.0;
                }
            }
        }
    }

    let mut poc_idx = 0usize;
    let mut max_bin_weight = 0.0_f64;
    let mut total_weight = 0.0_f64;
    for (i, bin) in bins.iter().enumerate() {
        total_weight += bin.weight;
        if bin.weight > max_bin_weight {
            max_bin_weight = bin.weight;
            poc_idx = i;
        }
    }

    if total_weight <= 0.0 {
        return None;
    }

    // 70% Value Area expansion outward from POC.
    let target = total_weight * 0.70;
    let mut va_low = poc_idx;
    let mut va_high = poc_idx;
    let mut accum = bins[poc_idx].weight;
    bins[poc_idx].in_value_area = true;

    while accum < target && (va_low > 0 || va_high + 1 < bins.len()) {
        let down_w = if va_low > 0 {
            bins[va_low - 1].weight
        } else {
            -1.0
        };
        let up_w = if va_high + 1 < bins.len() {
            bins[va_high + 1].weight
        } else {
            -1.0
        };
        if up_w >= down_w && va_high + 1 < bins.len() {
            va_high += 1;
            bins[va_high].in_value_area = true;
            accum += bins[va_high].weight;
        } else if va_low > 0 {
            va_low -= 1;
            bins[va_low].in_value_area = true;
            accum += bins[va_low].weight;
        } else {
            break;
        }
    }

    let poc = bins[poc_idx].mid;
    let val = bins[va_low].low;
    let vah = bins[va_high].high;

    Some(VolumeProfile {
        mode,
        min_price,
        max_price,
        bins,
        total_weight,
        max_bin_weight,
        poc_idx,
        poc,
        vah,
        val,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(low: f64, high: f64, volume: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: 0,
            open: low,
            high,
            low,
            close: high,
            volume,
        }
    }

    #[test]
    fn volume_profile_computes_poc_vah_val() {
        // 4 bins across [100, 104]: [100,101], [101,102], [102,103], [103,104]
        let bars = vec![
            bar(100.0, 100.0, 10.0), // bin 0: 10
            bar(101.5, 101.5, 60.0), // bin 1: 60 (POC)
            bar(102.5, 102.5, 25.0), // bin 2: 25
            bar(103.5, 104.0, 5.0),  // bin 3: 5 (sets max_price = 104.0)
        ];
        let profile = compute_volume_profile(&bars, 4).unwrap();
        assert_eq!(profile.mode, ProfileMode::Volume);
        assert_eq!(profile.poc_idx, 1);
        assert!((profile.poc - 101.5).abs() < 1e-9);
        assert!((profile.total_weight - 100.0).abs() < 1e-9);
        // 70% = 70. Starts at bin 1 (60), expands up to bin 2 (25) -> 85 >= 70.
        assert!((profile.val - 101.0).abs() < 1e-9);
        assert!((profile.vah - 103.0).abs() < 1e-9);
        assert!(!profile.bins[0].in_value_area);
        assert!(profile.bins[1].in_value_area);
        assert!(profile.bins[2].in_value_area);
        assert!(!profile.bins[3].in_value_area);
    }

    #[test]
    fn volume_profile_falls_back_to_tpo_when_volume_is_zero() {
        let bars = vec![
            bar(100.0, 102.0, 0.0),
            bar(101.0, 102.0, 0.0),
            bar(101.0, 101.5, 0.0),
            bar(103.0, 104.0, 0.0),
        ];
        let profile = compute_volume_profile(&bars, 4).unwrap();
        assert_eq!(profile.mode, ProfileMode::Tpo);
        assert_eq!(profile.mode.label(), "TPO (no vol)");
        // Bin 1 [101,102] is touched by bars 0, 1, 2 -> highest count = 3.
        assert_eq!(profile.poc_idx, 1);
        assert!((profile.bins[1].weight - 3.0).abs() < 1e-9);
        assert!(profile.val <= profile.poc);
        assert!(profile.poc <= profile.vah);
    }

    #[test]
    fn volume_profile_handles_empty_and_flat_range() {
        assert!(compute_volume_profile(&[], 24).is_none());
        assert!(compute_volume_profile(&[bar(10.0, 10.0, 5.0)], 0).is_none());

        let flat = compute_volume_profile(&[bar(2500.0, 2500.0, 0.0)], 24).unwrap();
        assert_eq!(flat.mode, ProfileMode::Tpo);
        assert_eq!(flat.bins.len(), 1);
        assert!((flat.poc - 2500.0).abs() < 1e-9);
        assert!((flat.vah - 2500.0).abs() < 1e-9);
        assert!((flat.val - 2500.0).abs() < 1e-9);
    }
}
