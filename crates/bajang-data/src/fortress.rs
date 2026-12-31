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
    let already_sorted = bars.windows(2).all(|w| w[0].timestamp <= w[1].timestamp);
    let seconds = match tf {
        Timeframe::M5 => {
            return if already_sorted {
                bars.to_vec()
            } else {
                let mut sorted = bars.to_vec();
                sorted.sort_by_key(|bar| bar.timestamp);
                sorted
            };
        }
        Timeframe::M15 => 900,
        Timeframe::H1 => 3600,
        Timeframe::H4 => 14400,
        Timeframe::D1 => 86400,
    };
    let owned;
    let slice = if already_sorted {
        bars
    } else {
        let mut sorted = bars.to_vec();
        sorted.sort_by_key(|bar| bar.timestamp);
        owned = sorted;
        owned.as_slice()
    };
    let mut out: Vec<Bar> = Vec::new();
    for bar in slice {
        let bucket = bar.timestamp.div_euclid(seconds) * seconds;
        if let Some(last) = out.last_mut().filter(|last| last.timestamp == bucket) {
            last.high = last.high.max(bar.high);
            last.low = last.low.min(bar.low);
            last.close = bar.close;
            last.volume += bar.volume;
        } else {
            out.push(Bar {
                timestamp: bucket,
                ..*bar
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
/// Resolve the local Fortress M5 Parquet directory.
///
/// Priority order:
/// 1. Explicit `dir` argument when provided.
/// 2. `BAJANG_DATA_DIR` environment variable (supports either the directory
///    containing `*_m5.parquet` files directly or a parent containing
///    `fortress_parquet_m5/`).
/// 3. Legacy `FORTRESS_M5_DIR` environment variable.
/// 4. Built-in local fallback (`DEFAULT_DIR`).
pub fn resolve_fortress_dir(dir: Option<&Path>) -> PathBuf {
    if let Some(d) = dir {
        return d.to_path_buf();
    }
    if let Some(raw) = std::env::var_os("BAJANG_DATA_DIR").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(raw);
        let nested = path.join("fortress_parquet_m5");
        if nested.is_dir() {
            return nested;
        }
        return path;
    }
    if let Some(raw) = std::env::var_os("FORTRESS_M5_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(raw);
    }
    PathBuf::from(DEFAULT_DIR)
}

/// Discovered local Fortress M5 Parquet asset entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFortressAsset {
    pub symbol: String,
    pub file: String,
    pub label: String,
    pub is_favorite: bool,
}

const KNOWN_EXTRA_ASSETS: &[(&str, &str, &str)] = &[
    ("xagusd", "XAGUSD", "Silver (XAGUSD)"),
    ("audusd", "AUDUSD", "AUD/USD"),
    ("nzdusd", "NZDUSD", "NZD/USD"),
    ("usdcad", "USDCAD", "USD/CAD"),
    ("usdchf", "USDCHF", "USD/CHF"),
    ("eurgbp", "EURGBP", "EUR/GBP"),
    ("eurjpy", "EURJPY", "EUR/JPY"),
    ("eurchf", "EURCHF", "EUR/CHF"),
    ("euraud", "EURAUD", "EUR/AUD"),
    ("eurcad", "EURCAD", "EUR/CAD"),
    ("eurnzd", "EURNZD", "EUR/NZD"),
    ("gbpchf", "GBPCHF", "GBP/CHF"),
    ("gbpaud", "GBPAUD", "GBP/AUD"),
    ("gbpcad", "GBPCAD", "GBP/CAD"),
    ("gbpnzd", "GBPNZD", "GBP/NZD"),
    ("audjpy", "AUDJPY", "AUD/JPY"),
    ("audchf", "AUDCHF", "AUD/CHF"),
    ("audcad", "AUDCAD", "AUD/CAD"),
    ("audnzd", "AUDNZD", "AUD/NZD"),
    ("nzdjpy", "NZDJPY", "NZD/JPY"),
    ("nzdchf", "NZDCHF", "NZD/CHF"),
    ("nzdcad", "NZDCAD", "NZD/CAD"),
    ("cadjpy", "CADJPY", "CAD/JPY"),
    ("cadchf", "CADCHF", "CAD/CHF"),
    ("chfjpy", "CHFJPY", "CHF/JPY"),
    ("usa100idxusd", "NAS100", "US Tech 100"),
    ("usatechidxusd", "NAS100", "US Tech 100"),
    ("fraidx eur", "FRA40", "France 40"),
    ("fraidxeur", "FRA40", "France 40"),
    ("espidxeur", "ESP35", "Spain 35"),
    ("eusidxeur", "EU50", "Euro Stoxx 50"),
    ("hkghkd", "HK50", "Hong Kong 50"),
    ("hkgidxhkd", "HK50", "Hong Kong 50"),
    ("ausidxaud", "AUS200", "Australia 200"),
    ("lightcmdusd", "WTI", "Crude Oil (WTI)"),
    ("brentcmdusd", "BRENT", "Brent Crude"),
    ("xtiusd", "WTI", "Crude Oil (WTI)"),
    ("xbrusd", "BRENT", "Brent Crude"),
];

const ISO_CURRENCIES: &[&str] = &[
    "USD", "EUR", "GBP", "JPY", "AUD", "NZD", "CAD", "CHF", "SEK", "NOK", "SGD", "HKD", "MXN",
    "ZAR", "TRY", "PLN", "CNH",
];

fn format_discovered_asset(file_name: &str) -> Option<DiscoveredFortressAsset> {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix("_m5.parquet")?;
    if stem.is_empty() {
        return None;
    }
    if let Some((fav_idx, asset)) = FORTRESS_ASSETS
        .iter()
        .enumerate()
        .find(|(_, a)| a.file.eq_ignore_ascii_case(file_name))
    {
        let _ = fav_idx;
        return Some(DiscoveredFortressAsset {
            symbol: asset.symbol.to_string(),
            file: file_name.to_string(),
            label: asset.label.to_string(),
            is_favorite: true,
        });
    }
    if let Some((_, sym, label)) = KNOWN_EXTRA_ASSETS
        .iter()
        .find(|(known_stem, _, _)| *known_stem == stem)
    {
        return Some(DiscoveredFortressAsset {
            symbol: (*sym).to_string(),
            file: file_name.to_string(),
            label: (*label).to_string(),
            is_favorite: false,
        });
    }
    let upper = stem.to_ascii_uppercase();
    let label = if upper.len() == 6
        && ISO_CURRENCIES.contains(&&upper[0..3])
        && ISO_CURRENCIES.contains(&&upper[3..6])
    {
        format!("{}/{}", &upper[0..3], &upper[3..6])
    } else {
        upper.clone()
    };
    Some(DiscoveredFortressAsset {
        symbol: upper,
        file: file_name.to_string(),
        label,
        is_favorite: false,
    })
}

/// Dynamically discover all `*_m5.parquet` datasets in the resolved Fortress
/// directory.
///
/// Favorites from [`FORTRESS_ASSETS`] keep their canonical order first, followed
/// by any additional discovered assets sorted alphabetically by symbol. If the
/// directory does not exist or contains no matching Parquet files, falls back
/// to the built-in [`FORTRESS_ASSETS`] list.
pub fn discover_fortress_assets(dir: Option<&Path>) -> Vec<DiscoveredFortressAsset> {
    let root = resolve_fortress_dir(dir);
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(asset) = format_discovered_asset(file_name) {
                found.push(asset);
            }
        }
    }
    if found.is_empty() {
        return FORTRESS_ASSETS
            .iter()
            .map(|a| DiscoveredFortressAsset {
                symbol: a.symbol.to_string(),
                file: a.file.to_string(),
                label: a.label.to_string(),
                is_favorite: true,
            })
            .collect();
    }

    let fav_rank = |sym: &str| {
        FORTRESS_ASSETS
            .iter()
            .position(|a| a.symbol.eq_ignore_ascii_case(sym))
    };
    found.sort_by(|a, b| match (fav_rank(&a.symbol), fav_rank(&b.symbol)) {
        (Some(ia), Some(ib)) => ia.cmp(&ib),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.symbol.cmp(&b.symbol).then_with(|| a.file.cmp(&b.file)),
    });
    found.dedup_by(|a, b| a.symbol.eq_ignore_ascii_case(&b.symbol));
    found
}

/// Resolve the local Fortress M5 Parquet file path for `symbol`.
///
/// Uses `dir` when provided, otherwise `BAJANG_DATA_DIR`, then
/// `FORTRESS_M5_DIR`, then the built-in local Fortress directory. Matches
/// [`FORTRESS_ASSETS`] first and falls back to dynamically discovered
/// `*_m5.parquet` files.
pub fn resolve_fortress_parquet_path(symbol: &str, dir: Option<&Path>) -> Option<PathBuf> {
    let root = resolve_fortress_dir(dir);
    if let Some(asset) = FORTRESS_ASSETS
        .iter()
        .find(|a| a.symbol.eq_ignore_ascii_case(symbol))
    {
        return Some(root.join(asset.file));
    }
    discover_fortress_assets(Some(&root))
        .into_iter()
        .find(|a| a.symbol.eq_ignore_ascii_case(symbol))
        .map(|a| root.join(a.file))
}

fn fortress_updater_bin_name() -> &'static str {
    if cfg!(windows) {
        "fortress-updater.exe"
    } else {
        "fortress-updater"
    }
}

/// Locate the compiled Rust `fortress-updater` binary.
///
/// Priority order:
/// 1. `BAJANG_UPDATER_BIN` environment variable when set and non-empty.
/// 2. `<root>/fortress_updater_rs/target/release/fortress-updater[.exe]`
/// 3. `<root_parent>/fortress_updater_rs/target/release/fortress-updater[.exe]`
pub fn resolve_fortress_updater_bin(dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("BAJANG_UPDATER_BIN").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(raw);
        return candidate.is_file().then_some(candidate);
    }
    let root = resolve_fortress_dir(dir);
    let rel = Path::new("fortress_updater_rs")
        .join("target")
        .join("release")
        .join(fortress_updater_bin_name());
    let direct = root.join(&rel);
    if direct.is_file() {
        return Some(direct);
    }
    let parent = root.parent()?.join(&rel);
    if parent.is_file() {
        return Some(parent);
    }
    None
}

/// Return the lowercase asset stem (e.g. `"xauusd"`, `"usa500idxusd"`) for a
/// Fortress symbol by stripping `_m5.parquet` from its resolved filename.
pub fn fortress_asset_stem(symbol: &str, dir: Option<&Path>) -> Option<String> {
    let path = resolve_fortress_parquet_path(symbol, dir)?;
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    name.strip_suffix("_m5.parquet").map(ToOwned::to_owned)
}

/// Return `true` when any bar in `bars` carries positive volume.
pub fn bars_have_volume(bars: &[Bar]) -> bool {
    bars.iter().any(|b| b.volume > 0.0)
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
    fn resolves_explicit_dir_and_discovers_all_m5_parquets() {
        let tmp = std::env::temp_dir().join(format!(
            "bajang-fortress-discover-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        for name in [
            "xauusd_m5.parquet",
            "eurusd_m5.parquet",
            "audusd_m5.parquet",
            "eurgbp_m5.parquet",
            "usa100idxusd_m5.parquet",
            "custompair_m5.parquet",
            "ignore_h1.parquet",
            "notes.txt",
        ] {
            std::fs::write(tmp.join(name), b"").unwrap();
        }

        let discovered = discover_fortress_assets(Some(&tmp));
        let symbols: Vec<&str> = discovered.iter().map(|a| a.symbol.as_str()).collect();
        // Favorites come first in canonical order, then extra assets alphabetically.
        assert_eq!(
            symbols,
            vec!["XAUUSD", "EURUSD", "AUDUSD", "CUSTOMPAIR", "EURGBP", "NAS100"]
        );
        assert!(discovered[0].is_favorite);
        assert!(discovered[1].is_favorite);
        assert!(!discovered[2].is_favorite);
        assert_eq!(discovered[2].label, "AUD/USD");
        assert_eq!(discovered[4].label, "EUR/GBP");
        assert_eq!(discovered[5].label, "US Tech 100");
        assert_eq!(
            resolve_fortress_parquet_path("AUDUSD", Some(&tmp)),
            Some(tmp.join("audusd_m5.parquet"))
        );
        assert_eq!(
            fortress_asset_stem("NAS100", Some(&tmp)),
            Some("usa100idxusd".to_string())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn discover_falls_back_to_builtin_assets_when_dir_missing() {
        let missing = Path::new("/nonexistent/bajang-missing-fortress-dir");
        let discovered = discover_fortress_assets(Some(missing));
        assert_eq!(discovered.len(), FORTRESS_ASSETS.len());
        assert_eq!(discovered[0].symbol, "XAUUSD");
    }

    #[test]
    fn bajang_data_dir_and_updater_bin_env_override() {
        let prev_data = std::env::var_os("BAJANG_DATA_DIR");
        let prev_legacy = std::env::var_os("FORTRESS_M5_DIR");
        let prev_bin = std::env::var_os("BAJANG_UPDATER_BIN");

        let tmp = std::env::temp_dir().join(format!(
            "bajang-data-dir-env-{}",
            std::process::id()
        ));
        let parquet_dir = tmp.join("fortress_parquet_m5");
        let updater_dir = tmp.join("fortress_updater_rs").join("target").join("release");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&parquet_dir).unwrap();
        std::fs::create_dir_all(&updater_dir).unwrap();
        let default_bin = updater_dir.join(fortress_updater_bin_name());
        let override_bin = tmp.join("custom-updater");
        std::fs::write(&default_bin, b"").unwrap();
        std::fs::write(&override_bin, b"").unwrap();

        std::env::remove_var("BAJANG_UPDATER_BIN");
        std::env::remove_var("FORTRESS_M5_DIR");

        // Point directly at parquet_dir.
        std::env::set_var("BAJANG_DATA_DIR", &parquet_dir);
        assert_eq!(resolve_fortress_dir(None), parquet_dir);
        assert_eq!(resolve_fortress_updater_bin(None), Some(default_bin.clone()));

        // Point at parent root containing fortress_parquet_m5/.
        std::env::set_var("BAJANG_DATA_DIR", &tmp);
        assert_eq!(resolve_fortress_dir(None), parquet_dir);
        assert_eq!(resolve_fortress_updater_bin(None), Some(default_bin));

        // Explicit BAJANG_UPDATER_BIN overrides discovered path.
        std::env::set_var("BAJANG_UPDATER_BIN", &override_bin);
        assert_eq!(resolve_fortress_updater_bin(None), Some(override_bin));

        // Missing BAJANG_UPDATER_BIN returns None instead of falling back.
        std::env::set_var("BAJANG_UPDATER_BIN", tmp.join("does-not-exist"));
        assert_eq!(resolve_fortress_updater_bin(None), None);

        // Restore env.
        match prev_data {
            Some(v) => std::env::set_var("BAJANG_DATA_DIR", v),
            None => std::env::remove_var("BAJANG_DATA_DIR"),
        }
        match prev_legacy {
            Some(v) => std::env::set_var("FORTRESS_M5_DIR", v),
            None => std::env::remove_var("FORTRESS_M5_DIR"),
        }
        match prev_bin {
            Some(v) => std::env::set_var("BAJANG_UPDATER_BIN", v),
            None => std::env::remove_var("BAJANG_UPDATER_BIN"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn fortress_updater_bin_name_matches_platform() {
        let name = fortress_updater_bin_name();
        if cfg!(windows) {
            assert_eq!(name, "fortress-updater.exe");
        } else {
            assert_eq!(name, "fortress-updater");
        }
    }

    #[test]
    fn multi_year_parquet_returns_all_years_without_six_month_cap() {
        let tmp = std::env::temp_dir().join(format!(
            "bajang-fortress-multi-year-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("xauusd_m5.parquet");

        // 2016-01-04 (Monday) through 2026-12-28 (Monday): 11 full years, one bar per year.
        let bars: Vec<Bar> = (0..11)
            .map(|year_idx| {
                let ts = 1_451_865_600 + year_idx * 365 * 86_400 + 3600;
                let price = 1100.0 + year_idx as f64 * 100.0;
                bar(ts, price, price + 5.0, price - 2.0, price + 1.0)
            })
            .collect();
        crate::oanda::write_bars_parquet_atomic(&path, &bars).unwrap();

        let all = load_fortress_bars("XAUUSD", StatsWindow::All, Some(&tmp)).unwrap();
        assert_eq!(all.len(), 11);
        assert_eq!(all.first().unwrap().timestamp, bars.first().unwrap().timestamp);
        assert_eq!(all.last().unwrap().timestamp, bars.last().unwrap().timestamp);
        assert_eq!(resample_bars(&all, Timeframe::D1).len(), 11);
        assert_eq!(resample_bars(&all, Timeframe::H4).len(), 11);
        assert_eq!(resample_bars(&all, Timeframe::H1).len(), 11);

        // Sanity check: SixMonths still applies the ~183-day window for stats views.
        let six_m = load_fortress_bars("XAUUSD", StatsWindow::SixMonths, Some(&tmp)).unwrap();
        assert_eq!(six_m.len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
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
        assert!(bars.last().unwrap().timestamp >= 1_795_388_400); // at least Sunday 23:00 UTC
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
