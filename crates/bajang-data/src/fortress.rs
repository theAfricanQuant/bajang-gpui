//! Direct reader for the local Fortress M5 Parquet datasets.
use crate::{Bar, DataError, Timeframe};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use std::{
    fs::File,
    path::{Path, PathBuf},
};
const DEFAULT_DIR: &str =
    "/home/siseng/Documents/07_TradingStuff/Backtesting/data/BreakoutOS/fortress_parquet_m5";
const MIN_HOLIDAY_FLAT_RUN: usize = 12;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FortressAsset {
    pub symbol: &'static str,
    pub file: &'static str,
    pub label: &'static str,
}
pub const FORTRESS_ASSETS: [FortressAsset; 11] = [
    FortressAsset {
        symbol: "XAUUSD",
        file: "xauusd_m5.parquet",
        label: "Gold (XAUUSD)",
    },
    FortressAsset {
        symbol: "EURUSD",
        file: "eurusd_m5.parquet",
        label: "EUR/USD",
    },
    FortressAsset {
        symbol: "GBPUSD",
        file: "gbpusd_m5.parquet",
        label: "GBP/USD",
    },
    FortressAsset {
        symbol: "GBPJPY",
        file: "gbpjpy_m5.parquet",
        label: "GBP/JPY",
    },
    FortressAsset {
        symbol: "USDJPY",
        file: "usdjpy_m5.parquet",
        label: "USD/JPY",
    },
    FortressAsset {
        symbol: "DXY",
        file: "dollaridxusd_m5.parquet",
        label: "US Dollar Index",
    },
    FortressAsset {
        symbol: "US500",
        file: "usa500idxusd_m5.parquet",
        label: "US 500",
    },
    FortressAsset {
        symbol: "US30",
        file: "usa30idxusd_m5.parquet",
        label: "US 30",
    },
    FortressAsset {
        symbol: "DE40",
        file: "deuidxeur_m5.parquet",
        label: "Germany 40",
    },
    FortressAsset {
        symbol: "UK100",
        file: "gbridxgbp_m5.parquet",
        label: "UK 100",
    },
    FortressAsset {
        symbol: "JP225",
        file: "jpnidxjpy_m5.parquet",
        label: "Japan 225",
    },
];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsWindow {
    SixMonths,
    OneYear,
    ThreeYears,
    All,
}

/// Aggregate canonical M5 bars into coarser candles without filling gaps.
pub fn resample_bars(bars: &[Bar], tf: Timeframe) -> Vec<Bar> {
    let seconds = match tf {
        Timeframe::M5 => {
            return {
                let mut sorted = bars.to_vec();
                sorted.sort_by_key(|bar| bar.timestamp);
                sorted
            }
        }
        Timeframe::M15 => 900,
        Timeframe::H1 => 3600,
        Timeframe::H4 => 14400,
        Timeframe::D1 => 86400,
    };
    let mut sorted = bars.to_vec();
    sorted.sort_by_key(|bar| bar.timestamp);
    let mut out: Vec<Bar> = Vec::new();
    for bar in sorted {
        let bucket = bar.timestamp.div_euclid(seconds) * seconds;
        if let Some(last) = out.last_mut().filter(|last| last.timestamp == bucket) {
            last.high = last.high.max(bar.high);
            last.low = last.low.min(bar.low);
            last.close = bar.close;
            last.volume += bar.volume;
        } else {
            out.push(Bar {
                timestamp: bucket,
                ..bar
            });
        }
    }
    out
}
impl StatsWindow {
    pub fn duration_secs(self) -> Option<i64> {
        match self {
            Self::SixMonths => Some(183 * 86400),
            Self::OneYear => Some(365 * 86400),
            Self::ThreeYears => Some(1095 * 86400),
            Self::All => None,
        }
    }
}
fn numeric(f: &Field) -> Option<f64> {
    match f {
        Field::Double(v) => Some(*v),
        Field::Float(v) => Some(*v as f64),
        Field::Long(v) => Some(*v as f64),
        Field::Int(v) => Some(*v as f64),
        Field::Short(v) => Some(*v as f64),
        Field::Byte(v) => Some(*v as f64),
        _ => None,
    }
}
fn timestamp(f: &Field) -> Option<i64> {
    match f {
        Field::TimestampMillis(v) => Some(*v),
        Field::TimestampMicros(v) => Some(*v),
        _ => numeric(f).and_then(|v| if v.is_finite() { Some(v as i64) } else { None }),
    }
}
fn is_closed_market_flat(bar: &Bar) -> bool {
    let weekday = (bar.timestamp.div_euclid(86_400) + 4).rem_euclid(7);
    bar.open == bar.high
        && bar.high == bar.low
        && bar.low == bar.close
        && (weekday == 6 || weekday == 0)
}
fn drop_long_flat_runs(bars: Vec<Bar>, min_run: usize) -> Vec<Bar> {
    let mut kept = Vec::with_capacity(bars.len());
    let mut run = Vec::new();
    let mut run_open = None;

    let flush_run = |run: &mut Vec<Bar>, kept: &mut Vec<Bar>| {
        if run.len() < min_run {
            kept.append(run);
        } else {
            run.clear();
        }
    };

    for bar in bars {
        let flat = bar.open == bar.high && bar.high == bar.low && bar.low == bar.close;
        if flat && run_open.is_none_or(|open| open == bar.open) {
            run_open = Some(bar.open);
            run.push(bar);
        } else {
            flush_run(&mut run, &mut kept);
            run_open = None;
            if flat {
                run_open = Some(bar.open);
                run.push(bar);
            } else {
                kept.push(bar);
            }
        }
    }
    flush_run(&mut run, &mut kept);
    kept
}
fn col<'a>(r: &'a parquet::record::Row, name: &str) -> Option<&'a Field> {
    r.get_column_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, f)| f)
}
/// Resolve the local Fortress M5 Parquet file path for `symbol`.
///
/// Uses `dir` when provided, otherwise the `FORTRESS_M5_DIR` environment
/// variable, otherwise the default local Fortress directory. Returns `None`
/// for symbols not listed in [`FORTRESS_ASSETS`].
pub fn resolve_fortress_parquet_path(symbol: &str, dir: Option<&Path>) -> Option<PathBuf> {
    let asset = FORTRESS_ASSETS
        .iter()
        .find(|a| a.symbol.eq_ignore_ascii_case(symbol))?;
    let root = dir
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("FORTRESS_M5_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIR));
    Some(root.join(asset.file))
}

pub fn load_fortress_bars(
    symbol: &str,
    window: StatsWindow,
    dir: Option<&Path>,
) -> Result<Vec<Bar>, DataError> {
    let path = resolve_fortress_parquet_path(symbol, dir)
        .ok_or_else(|| DataError::Parse(format!("unknown Fortress symbol: {symbol}")))?;
    let file =
        File::open(&path).map_err(|e| DataError::CacheIo(format!("{}: {e}", path.display())))?;
    let reader = SerializedFileReader::new(file).map_err(|e| DataError::Parse(e.to_string()))?;
    let iter = reader
        .get_row_iter(None)
        .map_err(|e| DataError::Parse(e.to_string()))?;
    let mut raw = Vec::new();
    for row in iter {
        let row = row.map_err(|e| DataError::Parse(e.to_string()))?;
        let (Some(o), Some(h), Some(l), Some(c), Some(t)) = (
            col(&row, "open").and_then(numeric),
            col(&row, "high").and_then(numeric),
            col(&row, "low").and_then(numeric),
            col(&row, "close").and_then(numeric),
            col(&row, "timestamp").and_then(timestamp),
        ) else {
            continue;
        };
        if [o, h, l, c].iter().all(|v| v.is_finite()) {
            let v = col(&row, "volume").and_then(numeric).unwrap_or(0.0);
            raw.push((t, o, h, l, c, v));
        }
    }
    if raw.is_empty() {
        return Err(DataError::Empty);
    }
    raw.sort_by_key(|r| r.0);
    let largest = raw.iter().map(|r| r.0.abs()).max().unwrap_or(0);
    let divisor = if largest >= 100_000_000_000_000_000 {
        1_000_000_000
    } else if largest >= 100_000_000_000_000 {
        1_000_000
    } else if largest >= 100_000_000_000 {
        1_000
    } else {
        1
    };
    let kept: Vec<Bar> = drop_long_flat_runs(
        raw.into_iter()
            .map(|(t, open, high, low, close, volume)| Bar {
                timestamp: t / divisor,
                open,
                high,
                low,
                close,
                volume,
            })
            .filter(|bar| !is_closed_market_flat(bar))
            .collect(),
        MIN_HOLIDAY_FLAT_RUN,
    );
    let latest_kept = kept.last().ok_or(DataError::Empty)?.timestamp;
    let cutoff = window
        .duration_secs()
        .map(|seconds| latest_kept.saturating_sub(seconds));
    Ok(kept
        .into_iter()
        .filter(|bar| !cutoff.is_some_and(|cutoff| bar.timestamp < cutoff))
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn bar(timestamp: i64, open: f64, high: f64, low: f64, close: f64) -> Bar {
        Bar {
            timestamp,
            open,
            high,
            low,
            close,
            volume: 2.0,
        }
    }

    #[test]
    fn closed_market_filter_drops_only_weekend_flats() {
        // 2026-11-21 Saturday, 2026-11-22 Sunday, 2026-11-23 Monday.
        assert!(is_closed_market_flat(&bar(
            1_795_219_200,
            1.3,
            1.3,
            1.3,
            1.3
        )));
        assert!(is_closed_market_flat(&bar(
            1_795_305_600,
            1.3,
            1.3,
            1.3,
            1.3
        )));
        assert!(!is_closed_market_flat(&bar(
            1_795_384_800,
            1.3,
            1.31,
            1.29,
            1.3
        )));
        assert!(!is_closed_market_flat(&bar(
            1_795_392_000,
            1.3,
            1.3,
            1.3,
            1.3
        )));
    }

    #[test]
    fn keeps_three_bar_weekday_flat_stretch() {
        let bars = (0..3).map(|i| bar(i * 300, 1., 1., 1., 1.)).collect();
        assert_eq!(drop_long_flat_runs(bars, MIN_HOLIDAY_FLAT_RUN).len(), 3);
    }

    #[test]
    fn drops_twelve_bar_identical_flat_run() {
        let bars = (0..12).map(|i| bar(i * 300, 1., 1., 1., 1.)).collect();
        assert!(drop_long_flat_runs(bars, MIN_HOLIDAY_FLAT_RUN).is_empty());
    }

    #[test]
    fn non_flat_bar_breaks_flat_run() {
        let mut bars: Vec<_> = (0..6).map(|i| bar(i * 300, 1., 1., 1., 1.)).collect();
        bars.push(bar(1800, 1., 1.2, 0.9, 1.1));
        bars.extend((7..13).map(|i| bar(i * 300, 1., 1., 1., 1.)));
        assert_eq!(drop_long_flat_runs(bars, MIN_HOLIDAY_FLAT_RUN).len(), 13);
    }

    #[test]
    fn resamples_ohlc_and_preserves_gaps() {
        let bars = [
            bar(0, 10., 12., 9., 11.),
            bar(300, 11., 15., 10., 14.),
            bar(1800, 20., 21., 19., 20.),
        ];
        let m15 = resample_bars(&bars, Timeframe::M15);
        assert_eq!(m15.len(), 2);
        assert_eq!(
            m15[0],
            Bar {
                timestamp: 0,
                open: 10.,
                high: 15.,
                low: 9.,
                close: 14.,
                volume: 4.
            }
        );
        assert_eq!(m15[1].timestamp, 1800);
        assert_eq!(resample_bars(&bars, Timeframe::H4)[0].timestamp, 0);
        assert_eq!(resample_bars(&bars, Timeframe::H4)[0].high, 21.);
        assert_eq!(
            resample_bars(&bars, Timeframe::H1)[0],
            Bar {
                timestamp: 0,
                open: 10.,
                high: 21.,
                low: 9.,
                close: 20.,
                volume: 6.
            }
        );
        assert_eq!(
            resample_bars(&bars, Timeframe::D1)[0],
            Bar {
                timestamp: 0,
                open: 10.,
                high: 21.,
                low: 9.,
                close: 20.,
                volume: 6.
            }
        );
    }

    #[test]
    fn resample_sorts_m5_and_handles_empty() {
        let bars = [bar(300, 1., 1., 1., 1.), bar(0, 2., 2., 2., 2.)];
        assert_eq!(resample_bars(&bars, Timeframe::M5)[0].timestamp, 0);
        assert!(resample_bars(&[], Timeframe::H1).is_empty());
    }
    #[test]
    fn typed_timestamps_are_read() {
        assert_eq!(
            timestamp(&Field::TimestampMillis(1_700_000_000_000)),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            timestamp(&Field::TimestampMicros(1_700_000_000_000_000)),
            Some(1_700_000_000_000_000)
        );
    }
    #[test]
    fn guarded_real_file_six_months_ordered() {
        let dir = Path::new(DEFAULT_DIR);
        if !dir.join("xauusd_m5.parquet").exists() {
            return;
        }
        let started = std::time::Instant::now();
        let bars = load_fortress_bars("XAUUSD", StatsWindow::SixMonths, Some(dir)).unwrap();
        eprintln!(
            "Fortress six-month read: {:?}, {} bars",
            started.elapsed(),
            bars.len()
        );
        assert!(!bars.is_empty());
        assert!(bars.windows(2).all(|w| w[0].timestamp <= w[1].timestamp));
    }

    #[test]
    fn guarded_gbpusd_recent_bars_exclude_weekend_flat_padding() {
        let dir = Path::new(DEFAULT_DIR);
        if !dir.join("gbpusd_m5.parquet").exists() {
            return;
        }
        let bars = load_fortress_bars("GBPUSD", StatsWindow::All, Some(dir)).unwrap();
        assert!(bars.len() >= 180);
        let recent = &bars[bars.len() - 180..];
        assert!(recent.iter().all(|bar| !is_closed_market_flat(bar)));
        assert!(recent.iter().any(|bar| bar.high > bar.low));
        assert_eq!(bars.last().unwrap().timestamp, 1_795_388_400); // Sunday 23:00 UTC
    }

    #[test]
    fn guarded_fortress_weekday_flat_stretches_are_reported() {
        let dir = Path::new(DEFAULT_DIR);
        if !dir.join(FORTRESS_ASSETS[0].file).exists() {
            return;
        }
        for asset in FORTRESS_ASSETS {
            let Ok(bars) = load_fortress_bars(asset.symbol, StatsWindow::All, Some(dir)) else {
                continue;
            };
            let mut max_run = 0;
            let mut run = 0;
            for bar in bars {
                let weekday = (bar.timestamp.div_euclid(86_400) + 4).rem_euclid(7);
                if weekday != 6
                    && weekday != 0
                    && bar.open == bar.high
                    && bar.high == bar.low
                    && bar.low == bar.close
                {
                    run += 1;
                    max_run = max_run.max(run);
                } else {
                    run = 0;
                }
            }
            eprintln!("{} longest weekday flat run: {max_run} bars", asset.symbol);
        }
    }
}
