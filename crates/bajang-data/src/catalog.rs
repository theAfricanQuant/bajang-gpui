//! Unified local data source registry (`catalog.json`).
//!
//! Resolves canonical Parquet paths across Manual Chart, IB, VB, Gold Box,
//! and `bajang-quant` so every subsystem reads and writes the exact same files.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::types::DataError;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Upstream market-data provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataProvider {
    Fortress,
    Oanda,
    Yahoo,
    Binance,
}

impl DataProvider {
    /// Human-readable provider label for UI display.
    pub fn label(self) -> &'static str {
        match self {
            DataProvider::Fortress => "Fortress",
            DataProvider::Oanda => "OANDA",
            DataProvider::Yahoo => "Yahoo",
            DataProvider::Binance => "Binance",
        }
    }

    /// Stable lowercase directory name used under the data root.
    pub fn dir_name(self) -> &'static str {
        match self {
            DataProvider::Fortress => "fortress",
            DataProvider::Oanda => "oanda",
            DataProvider::Yahoo => "yahoo",
            DataProvider::Binance => "binance",
        }
    }
}

/// Asset classification used for provider routing and display metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetClass {
    Forex,
    Metal,
    Cfd,
    Future,
    Equity,
    Index,
    Crypto,
}

/// A single registered local Parquet dataset in `catalog.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub symbol: String,
    pub display_name: String,
    pub provider: DataProvider,
    pub asset_class: AssetClass,
    pub base_tf: String,
    pub parquet_path: PathBuf,
    pub has_volume: bool,
    pub pip_size: Option<f64>,
    pub last_synced_ts: Option<i64>,
}

/// Registry of all local datasets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DataCatalog {
    #[serde(default)]
    pub entries: Vec<CatalogEntry>,
}

impl DataCatalog {
    /// Insert or replace an entry keyed by `(symbol, provider, base_tf)`.
    ///
    /// Matching on `symbol` and `base_tf` is ASCII case-insensitive so
    /// variants like `EURUSD`/`eurusd` or `M5`/`m5` do not create duplicates.
    pub fn upsert_entry(&mut self, entry: CatalogEntry) {
        if let Some(existing) = self.entries.iter_mut().find(|e| {
            e.provider == entry.provider
                && e.symbol.eq_ignore_ascii_case(&entry.symbol)
                && e.base_tf.eq_ignore_ascii_case(&entry.base_tf)
        }) {
            *existing = entry;
        } else {
            self.entries.push(entry);
        }
    }
}

/// Route an asset class to its canonical data provider.
///
/// - `Forex`, `Metal`, and `Cfd` always route to [`DataProvider::Oanda`].
/// - `Equity`, `Future`, and `Index` route to [`DataProvider::Yahoo`].
/// - `Crypto` routes to [`DataProvider::Binance`].
pub fn recommended_provider(_symbol: &str, asset_class: AssetClass) -> DataProvider {
    match asset_class {
        AssetClass::Forex | AssetClass::Metal | AssetClass::Cfd => DataProvider::Oanda,
        AssetClass::Equity | AssetClass::Future | AssetClass::Index => DataProvider::Yahoo,
        AssetClass::Crypto => DataProvider::Binance,
    }
}

/// Return `true` when `asset_class` is allowed to be routed through Yahoo Finance.
///
/// Yahoo is strictly restricted to `Equity`, `Future`, `Index`, and `Crypto`.
/// `Forex`, `Metal`, and `Cfd` must come from Dukascopy/Fortress (or OANDA).
pub fn is_yahoo_allowed(asset_class: AssetClass) -> bool {
    matches!(
        asset_class,
        AssetClass::Equity | AssetClass::Future | AssetClass::Index | AssetClass::Crypto
    )
}

/// Guard against routing `Forex`, `Metal`, or `Cfd` symbols through Yahoo Finance.
pub fn ensure_yahoo_allowed(symbol: &str, asset_class: AssetClass) -> Result<(), DataError> {
    if is_yahoo_allowed(asset_class) {
        Ok(())
    } else {
        Err(DataError::Parse(format!(
            "Yahoo routing blocked for {symbol} ({asset_class:?}): use Dukascopy/Fortress instead of Yahoo."
        )))
    }
}

/// Best-effort asset class inference from a ticker symbol string.
///
/// Used to enforce the strict Yahoo routing guard when only a raw ticker is
/// available. Unknown bare equity-like tickers default to [`AssetClass::Equity`].
pub fn infer_asset_class(symbol: &str) -> AssetClass {
    let raw = symbol.trim().to_ascii_uppercase();
    if raw.ends_with("=F") {
        return AssetClass::Future;
    }
    if raw.starts_with('^') {
        return AssetClass::Index;
    }
    if raw.ends_with("=X") {
        return AssetClass::Forex;
    }
    if raw.ends_with("-USD") || raw.ends_with("-EUR") || raw.ends_with("-GBP") {
        return AssetClass::Crypto;
    }
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if matches!(
        clean.as_str(),
        "XAUUSD"
            | "XAGUSD"
            | "XPTUSD"
            | "XPDUSD"
            | "XCUUSD"
            | "XAU"
            | "XAG"
            | "GOLD"
            | "SILVER"
    ) {
        return AssetClass::Metal;
    }
    const CFD_BASES: &[&str] = &[
        "SPX500", "NAS100", "US500", "US30", "US100", "USTEC", "DE30", "DE40", "UK100", "JP225",
        "FR40", "FRA40", "ESP35", "EU50", "HK50", "HK33", "AU200", "AUS200", "SG30", "CN50",
        "NL25", "CH20", "DXY", "WTI", "WTICO", "BRENT", "BCO", "NATGAS", "USOIL", "UKOIL", "CRUDE",
        "XTI", "XBR", "XNG",
    ];
    let base_prefix = raw
        .split(['_', '-', '/'])
        .next()
        .unwrap_or(clean.as_str());
    if CFD_BASES.contains(&clean.as_str())
        || CFD_BASES.contains(&base_prefix)
        || clean.contains("IDX")
        || clean.contains("CMD")
    {
        return AssetClass::Cfd;
    }
    if clean.len() == 6 {
        const CURRENCIES: &[&str] = &[
            "USD", "EUR", "GBP", "JPY", "AUD", "NZD", "CAD", "CHF", "SEK", "NOK", "SGD", "HKD",
            "MXN", "ZAR", "TRY", "PLN", "CNH",
        ];
        if CURRENCIES.contains(&&clean[0..3]) && CURRENCIES.contains(&&clean[3..6]) {
            return AssetClass::Forex;
        }
    }
    AssetClass::Equity
}

/// Default root directory for synced datasets.
///
/// Respects `BAJANG_DATA_DIR`, then `$XDG_DATA_HOME/bajang`, then
/// `$HOME/.local/share/bajang`.
pub fn default_data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("BAJANG_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("bajang");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local").join("share").join("bajang");
    }
    PathBuf::from(".local/share/bajang")
}

/// Default path to `catalog.json`.
///
/// Respects `BAJANG_CATALOG_PATH`, otherwise `<default_data_root>/catalog.json`.
pub fn default_catalog_path() -> PathBuf {
    if let Some(path) = std::env::var_os("BAJANG_CATALOG_PATH") {
        return PathBuf::from(path);
    }
    default_data_root().join("catalog.json")
}

/// Compute the canonical Parquet path for a dataset:
/// `<data_root>/<provider>/<base_tf>/<symbol_lower>_<base_tf>.parquet`.
pub fn parquet_path_for(
    data_root: &Path,
    provider: DataProvider,
    base_tf: &str,
    symbol: &str,
) -> PathBuf {
    let tf = base_tf.to_ascii_lowercase();
    let sym = symbol.to_ascii_lowercase();
    data_root
        .join(provider.dir_name())
        .join(&tf)
        .join(format!("{sym}_{tf}.parquet"))
}

/// Load a [`DataCatalog`] from disk, returning an empty catalog if the file
/// does not exist or cannot be parsed.
pub fn load_catalog(path: &Path) -> DataCatalog {
    let Ok(raw) = fs::read_to_string(path) else {
        return DataCatalog::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Atomically persist `catalog` to `path` via write-temp -> `sync_all` -> rename.
pub fn save_catalog_atomic(path: &Path, catalog: &DataCatalog) -> Result<(), DataError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| DataError::CacheIo(format!("create catalog dir {}: {e}", parent.display())))?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("catalog.json");
    let tmp_path = parent.join(format!(".{file_name}.tmp-{}-{seq}", std::process::id()));

    let json = serde_json::to_string_pretty(catalog)
        .map_err(|e| DataError::CacheIo(format!("serialize catalog: {e}")))?;

    let write_res = (|| -> Result<(), DataError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| DataError::CacheIo(format!("create temp {}: {e}", tmp_path.display())))?;
        file.write_all(json.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| DataError::CacheIo(format!("write temp {}: {e}", tmp_path.display())))?;
        drop(file);
        fs::rename(&tmp_path, path)
            .map_err(|e| DataError::CacheIo(format!("rename to {}: {e}", path.display())))
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Watchlist metadata for a default OANDA instrument.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WatchlistInstrument {
    pub symbol: &'static str,
    pub display_name: &'static str,
    pub asset_class: AssetClass,
    pub pip_size: f64,
}

/// Default OANDA watchlist covering FX majors, precious metals, and index CFDs.
pub fn default_oanda_watchlist() -> Vec<WatchlistInstrument> {
    vec![
        // FX majors
        WatchlistInstrument {
            symbol: "EUR_USD",
            display_name: "EUR/USD",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        WatchlistInstrument {
            symbol: "GBP_USD",
            display_name: "GBP/USD",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        WatchlistInstrument {
            symbol: "USD_JPY",
            display_name: "USD/JPY",
            asset_class: AssetClass::Forex,
            pip_size: 0.01,
        },
        WatchlistInstrument {
            symbol: "AUD_USD",
            display_name: "AUD/USD",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        WatchlistInstrument {
            symbol: "USD_CAD",
            display_name: "USD/CAD",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        WatchlistInstrument {
            symbol: "USD_CHF",
            display_name: "USD/CHF",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        WatchlistInstrument {
            symbol: "NZD_USD",
            display_name: "NZD/USD",
            asset_class: AssetClass::Forex,
            pip_size: 0.0001,
        },
        // Metals
        WatchlistInstrument {
            symbol: "XAU_USD",
            display_name: "Gold (XAU/USD)",
            asset_class: AssetClass::Metal,
            pip_size: 0.01,
        },
        WatchlistInstrument {
            symbol: "XAG_USD",
            display_name: "Silver (XAG/USD)",
            asset_class: AssetClass::Metal,
            pip_size: 0.001,
        },
        // Index CFDs
        WatchlistInstrument {
            symbol: "SPX500_USD",
            display_name: "US 500 (SPX500)",
            asset_class: AssetClass::Cfd,
            pip_size: 0.1,
        },
        WatchlistInstrument {
            symbol: "NAS100_USD",
            display_name: "US Tech 100 (NAS100)",
            asset_class: AssetClass::Cfd,
            pip_size: 0.1,
        },
        WatchlistInstrument {
            symbol: "DE30_EUR",
            display_name: "Germany 30 (DE30)",
            asset_class: AssetClass::Cfd,
            pip_size: 0.1,
        },
        WatchlistInstrument {
            symbol: "UK100_GBP",
            display_name: "UK 100 (UK100)",
            asset_class: AssetClass::Cfd,
            pip_size: 0.1,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bajang-catalog-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn provider_routing_follows_asset_class_rules() {
        assert_eq!(recommended_provider("EUR_USD", AssetClass::Forex), DataProvider::Oanda);
        assert_eq!(recommended_provider("XAUUSD", AssetClass::Metal), DataProvider::Oanda);
        assert_eq!(recommended_provider("XAGUSD", AssetClass::Metal), DataProvider::Oanda);
        assert_eq!(recommended_provider("SPX500", AssetClass::Cfd), DataProvider::Oanda);
        assert_eq!(recommended_provider("NAS100", AssetClass::Cfd), DataProvider::Oanda);
        assert_eq!(recommended_provider("DE30", AssetClass::Cfd), DataProvider::Oanda);
        assert_eq!(recommended_provider("UK100", AssetClass::Cfd), DataProvider::Oanda);

        assert_eq!(recommended_provider("AAPL", AssetClass::Equity), DataProvider::Yahoo);
        assert_eq!(recommended_provider("ES=F", AssetClass::Future), DataProvider::Yahoo);
        assert_eq!(recommended_provider("^GSPC", AssetClass::Index), DataProvider::Yahoo);
        assert_eq!(recommended_provider("BTC-USD", AssetClass::Crypto), DataProvider::Binance);
        assert_eq!(recommended_provider("BTCUSDT", AssetClass::Crypto), DataProvider::Binance);
    }

    #[test]
    fn yahoo_routing_guard_blocks_fx_metal_cfd_and_allows_others() {
        for sym in [
            "EURUSD",
            "EUR_USD",
            "GBPJPY",
            "EURUSD=X",
            "XAUUSD",
            "XAU_USD",
            "XAGUSD",
            "SPX500",
            "SPX500_USD",
            "NAS100",
            "NAS100_USD",
            "DE30",
            "DE30_EUR",
            "DE40",
            "UK100",
            "UK100_GBP",
            "US30_USD",
            "US500",
            "JP225_USD",
            "WTICO_USD",
            "BCO_USD",
            "USA500IDXUSD",
            "usa30idxusd",
            "usatechidxusd",
            "lightcmdusd",
            "brentcmdusd",
            "gascmdusd",
            "DXY",
        ] {
            let class = infer_asset_class(sym);
            assert!(
                !is_yahoo_allowed(class),
                "expected {sym} ({class:?}) to be blocked from Yahoo"
            );
            let err = ensure_yahoo_allowed(sym, class).unwrap_err();
            assert!(
                err.to_string().contains("Dukascopy/Fortress"),
                "expected clear error pointing to Dukascopy/Fortress, got: {err}"
            );
        }

        for sym in ["SPY", "QQQ", "AAPL", "ES=F", "NQ=F", "^GSPC", "BTC-USD"] {
            let class = infer_asset_class(sym);
            assert!(
                is_yahoo_allowed(class),
                "expected {sym} ({class:?}) to be allowed on Yahoo"
            );
            assert!(ensure_yahoo_allowed(sym, class).is_ok());
        }
    }

    #[test]
    fn provider_labels_and_dir_names() {
        assert_eq!(DataProvider::Fortress.label(), "Fortress");
        assert_eq!(DataProvider::Fortress.dir_name(), "fortress");
        assert_eq!(DataProvider::Oanda.label(), "OANDA");
        assert_eq!(DataProvider::Oanda.dir_name(), "oanda");
        assert_eq!(DataProvider::Yahoo.label(), "Yahoo");
        assert_eq!(DataProvider::Yahoo.dir_name(), "yahoo");
        assert_eq!(DataProvider::Binance.label(), "Binance");
        assert_eq!(DataProvider::Binance.dir_name(), "binance");
    }

    #[test]
    fn parquet_path_for_matches_canonical_layout() {
        let root = Path::new("/data/bajang");
        assert_eq!(
            parquet_path_for(root, DataProvider::Oanda, "M5", "XAU_USD"),
            PathBuf::from("/data/bajang/oanda/m5/xau_usd_m5.parquet")
        );
        assert_eq!(
            parquet_path_for(root, DataProvider::Yahoo, "d1", "AAPL"),
            PathBuf::from("/data/bajang/yahoo/d1/aapl_d1.parquet")
        );
        assert_eq!(
            parquet_path_for(root, DataProvider::Fortress, "m5", "EURUSD"),
            PathBuf::from("/data/bajang/fortress/m5/eurusd_m5.parquet")
        );
        assert_eq!(
            parquet_path_for(root, DataProvider::Binance, "M5", "BTCUSDT"),
            PathBuf::from("/data/bajang/binance/m5/btcusdt_m5.parquet")
        );
    }

    #[test]
    fn load_missing_catalog_returns_empty() {
        let dir = temp_dir("missing");
        let path = dir.join("does_not_exist.json");
        let cat = load_catalog(&path);
        assert!(cat.entries.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn catalog_save_load_round_trip_and_upsert() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join("catalog.json");

        let mut catalog = DataCatalog::default();
        catalog.upsert_entry(CatalogEntry {
            symbol: "XAU_USD".into(),
            display_name: "Gold (XAU/USD)".into(),
            provider: DataProvider::Oanda,
            asset_class: AssetClass::Metal,
            base_tf: "m5".into(),
            parquet_path: parquet_path_for(&dir, DataProvider::Oanda, "m5", "XAU_USD"),
            has_volume: true,
            pip_size: Some(0.01),
            last_synced_ts: Some(1_700_000_000),
        });
        assert_eq!(catalog.entries.len(), 1);

        // Upsert matching (symbol, provider, base_tf) updates in place.
        catalog.upsert_entry(CatalogEntry {
            symbol: "xau_usd".into(),
            display_name: "Gold (XAU/USD)".into(),
            provider: DataProvider::Oanda,
            asset_class: AssetClass::Metal,
            base_tf: "M5".into(),
            parquet_path: parquet_path_for(&dir, DataProvider::Oanda, "m5", "XAU_USD"),
            has_volume: true,
            pip_size: Some(0.01),
            last_synced_ts: Some(1_700_000_300),
        });
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.entries[0].last_synced_ts, Some(1_700_000_300));

        // Different base_tf inserts a new entry.
        catalog.upsert_entry(CatalogEntry {
            symbol: "XAU_USD".into(),
            display_name: "Gold (XAU/USD)".into(),
            provider: DataProvider::Oanda,
            asset_class: AssetClass::Metal,
            base_tf: "h1".into(),
            parquet_path: parquet_path_for(&dir, DataProvider::Oanda, "h1", "XAU_USD"),
            has_volume: true,
            pip_size: Some(0.01),
            last_synced_ts: None,
        });
        assert_eq!(catalog.entries.len(), 2);

        save_catalog_atomic(&path, &catalog).unwrap();
        let loaded = load_catalog(&path);
        assert_eq!(loaded, catalog);

        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_oanda_watchlist_contains_required_instruments() {
        let wl = default_oanda_watchlist();
        let symbols: Vec<&str> = wl.iter().map(|w| w.symbol).collect();
        for required in [
            "EUR_USD",
            "GBP_USD",
            "USD_JPY",
            "AUD_USD",
            "USD_CAD",
            "USD_CHF",
            "NZD_USD",
            "XAU_USD",
            "XAG_USD",
            "SPX500_USD",
            "NAS100_USD",
            "DE30_EUR",
            "UK100_GBP",
        ] {
            assert!(symbols.contains(&required), "missing {required} in watchlist");
        }
        for item in wl {
            assert_eq!(
                recommended_provider(item.symbol, item.asset_class),
                DataProvider::Oanda
            );
        }
    }
}
