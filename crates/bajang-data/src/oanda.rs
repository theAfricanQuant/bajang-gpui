//! Pure-Rust OANDA v20 Practice/Live candle client and incremental Parquet writer.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use parquet::basic::Compression;
use parquet::column::writer::ColumnWriter;
use parquet::file::properties::WriterProperties;
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::writer::SerializedFileWriter;
use parquet::record::Field;
use parquet::schema::parser::parse_message_type;
use serde::Deserialize;
use serde_json::Value;

use crate::types::Bar;

const PRACTICE_BASE_URL: &str = "https://api-fxpractice.oanda.com";
const LIVE_BASE_URL: &str = "https://api-fxtrade.oanda.com";
const MAX_OANDA_COUNT: usize = 5000;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const BAR_PARQUET_SCHEMA: &str = "
    message bar_schema {
        REQUIRED INT64 timestamp (TIMESTAMP(MILLIS, true));
        REQUIRED DOUBLE open;
        REQUIRED DOUBLE high;
        REQUIRED DOUBLE low;
        REQUIRED DOUBLE close;
        REQUIRED DOUBLE volume;
    }
";

/// OANDA v20 API environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OandaEnv {
    #[default]
    Practice,
    Live,
}

impl OandaEnv {
    /// Base REST endpoint for this environment.
    pub fn base_url(self) -> &'static str {
        match self {
            OandaEnv::Practice => PRACTICE_BASE_URL,
            OandaEnv::Live => LIVE_BASE_URL,
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "practice" => Ok(OandaEnv::Practice),
            "live" => Ok(OandaEnv::Live),
            other => Err(format!(
                "invalid OANDA environment '{other}' (expected 'practice' or 'live')"
            )),
        }
    }
}

/// Credentials and environment for OANDA v20 REST calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OandaConfig {
    pub token: String,
    pub environment: OandaEnv,
}

#[derive(Debug, Deserialize)]
struct FileConfig {
    oanda_api_token: Option<String>,
    oanda_environment: Option<String>,
}

fn default_config_path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("bajang").join("config.json"))
}

impl OandaConfig {
    /// Load OANDA configuration from environment variables first
    /// (`OANDA_API_TOKEN`, optional `OANDA_ENV`), falling back to
    /// `~/.config/bajang/config.json`.
    pub fn load() -> Result<Self, String> {
        let env_token = std::env::var("OANDA_API_TOKEN").ok();
        let env_name = std::env::var("OANDA_ENV").ok();
        let cfg_path = default_config_path();
        Self::load_from(cfg_path.as_deref(), env_token.as_deref(), env_name.as_deref())
    }

    fn load_from(
        config_path: Option<&Path>,
        env_token: Option<&str>,
        env_name: Option<&str>,
    ) -> Result<Self, String> {
        let file_cfg: Option<FileConfig> = config_path
            .filter(|p| p.exists())
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok());

        let token = env_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                file_cfg
                    .as_ref()
                    .and_then(|c| c.oanda_api_token.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .ok_or_else(|| {
                "OANDA_API_TOKEN is missing. Set the OANDA_API_TOKEN environment variable or add \"oanda_api_token\" to ~/.config/bajang/config.json.".to_string()
            })?;

        let raw_env = env_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                file_cfg
                    .as_ref()
                    .and_then(|c| c.oanda_environment.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });

        let environment = match raw_env {
            Some(s) => OandaEnv::parse(s)?,
            None => OandaEnv::Practice,
        };

        Ok(Self { token, environment })
    }
}

/// Normalize a user-facing symbol into OANDA v20 instrument format.
///
/// Examples:
/// - `"XAUUSD"` -> `"XAU_USD"`
/// - `"EURUSD"` -> `"EUR_USD"`
/// - `"EUR_USD"` -> `"EUR_USD"`
/// - `"SPX500"` -> `"SPX500_USD"`
/// - `"NAS100"` -> `"NAS100_USD"`
/// - `"DE30"` -> `"DE30_EUR"`
/// - `"UK100"` -> `"UK100_GBP"`
pub fn normalize_oanda_instrument(symbol: &str) -> String {
    let cleaned = symbol.trim().to_ascii_uppercase().replace(['/', '-'], "_");
    if cleaned.contains('_') {
        return cleaned;
    }
    match cleaned.as_str() {
        "SPX500" | "US500" => return "SPX500_USD".to_string(),
        "NAS100" | "US100" | "USTEC" => return "NAS100_USD".to_string(),
        "US30" => return "US30_USD".to_string(),
        "DE30" | "DE40" | "GER30" | "GER40" => return "DE30_EUR".to_string(),
        "UK100" => return "UK100_GBP".to_string(),
        "JP225" => return "JP225_USD".to_string(),
        "FR40" => return "FR40_EUR".to_string(),
        "EU50" => return "EU50_EUR".to_string(),
        "AU200" => return "AU200_AUD".to_string(),
        "WTICO" | "WTI" | "USOIL" => return "WTICO_USD".to_string(),
        "BCO" | "BRENT" | "UKOIL" => return "BCO_USD".to_string(),
        _ => {}
    }
    if cleaned.len() == 6 && cleaned.bytes().all(|b| b.is_ascii_alphabetic()) {
        return format!("{}_{}", &cleaned[..3], &cleaned[3..]);
    }
    cleaned
}

fn parse_json_f64(value: &Value) -> Option<f64> {
    match value {
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

/// Parse an OANDA v20 `/v3/instruments/{instrument}/candles` JSON payload into
/// chronological, deduplicated [`Bar`] values.
///
/// - Uses midpoint OHLC (`mid.o/h/l/c`).
/// - Skips incomplete candles (`complete == false`).
/// - Skips malformed, missing, or non-finite price/volume rows cleanly.
pub fn parse_oanda_candles_json(raw: &str) -> Result<Vec<Bar>, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid OANDA JSON payload: {e}"))?;
    let candles = root
        .get("candles")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing `candles` array in OANDA response".to_string())?;

    let mut bars = Vec::with_capacity(candles.len());
    for candle in candles {
        // Skip forming/incomplete candles so partial bars are never persisted.
        if !candle.get("complete").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(time_str) = candle.get("time").and_then(Value::as_str) else {
            continue;
        };
        let Ok(dt) = DateTime::parse_from_rfc3339(time_str) else {
            continue;
        };
        let Some(mid) = candle.get("mid").and_then(Value::as_object) else {
            continue;
        };
        let (Some(open), Some(high), Some(low), Some(close)) = (
            mid.get("o").and_then(parse_json_f64),
            mid.get("h").and_then(parse_json_f64),
            mid.get("l").and_then(parse_json_f64),
            mid.get("c").and_then(parse_json_f64),
        ) else {
            continue;
        };
        let volume = match candle.get("volume") {
            Some(v) => match parse_json_f64(v) {
                Some(vol) if vol >= 0.0 => vol,
                _ => continue,
            },
            None => 0.0,
        };
        bars.push(Bar {
            timestamp: dt.timestamp(),
            open,
            high,
            low,
            close,
            volume,
        });
    }
    Ok(merge_dedup_bars(Vec::new(), bars))
}

/// Merge existing and incoming bars, sorted ascending by UTC timestamp.
/// When both contain the same timestamp, the `incoming` bar wins.
pub fn merge_dedup_bars(existing: Vec<Bar>, incoming: Vec<Bar>) -> Vec<Bar> {
    let mut by_ts = BTreeMap::new();
    for bar in existing {
        by_ts.insert(bar.timestamp, bar);
    }
    for bar in incoming {
        by_ts.insert(bar.timestamp, bar);
    }
    by_ts.into_values().collect()
}

fn col<'a>(r: &'a parquet::record::Row, name: &str) -> Option<&'a Field> {
    r.get_column_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, f)| f)
}

fn numeric_field(f: &Field) -> Option<f64> {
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

fn timestamp_field(f: &Field) -> Option<i64> {
    match f {
        Field::TimestampMillis(v) => Some(*v),
        Field::TimestampMicros(v) => Some(*v),
        _ => numeric_field(f).and_then(|v| if v.is_finite() { Some(v as i64) } else { None }),
    }
}

/// Read bars from a Parquet file using the same schema conventions as `fortress`.
pub fn read_bars_parquet(path: &Path) -> Result<Vec<Bar>, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let reader = SerializedFileReader::new(file)
        .map_err(|e| format!("read parquet header {}: {e}", path.display()))?;
    let iter = reader
        .get_row_iter(None)
        .map_err(|e| format!("iterate parquet rows {}: {e}", path.display()))?;

    let mut raw = Vec::new();
    for row in iter {
        let row = row.map_err(|e| format!("read parquet row {}: {e}", path.display()))?;
        let (Some(o), Some(h), Some(l), Some(c), Some(t)) = (
            col(&row, "open").and_then(numeric_field),
            col(&row, "high").and_then(numeric_field),
            col(&row, "low").and_then(numeric_field),
            col(&row, "close").and_then(numeric_field),
            col(&row, "timestamp").and_then(timestamp_field),
        ) else {
            continue;
        };
        if [o, h, l, c].iter().all(|v| v.is_finite()) {
            let v = col(&row, "volume").and_then(numeric_field).unwrap_or(0.0);
            raw.push((t, o, h, l, c, v));
        }
    }

    if raw.is_empty() {
        return Ok(Vec::new());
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

    Ok(raw
        .into_iter()
        .map(|(t, open, high, low, close, volume)| Bar {
            timestamp: t / divisor,
            open,
            high,
            low,
            close,
            volume,
        })
        .collect())
}

/// Atomically write `bars` to a Parquet file using the canonical OHLCV schema
/// (`timestamp` as `TIMESTAMP(MILLIS, true)` UTC, `open/high/low/close/volume` as `DOUBLE`,
/// Snappy compression).
pub fn write_bars_parquet_atomic(path: &Path, bars: &[Bar]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("create parquet dir {}: {e}", parent.display()))?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bars.parquet");
    let tmp_path = parent.join(format!(".{file_name}.tmp-{}-{seq}", std::process::id()));

    let write_res = (|| -> Result<(), String> {
        let schema = Arc::new(
            parse_message_type(BAR_PARQUET_SCHEMA)
                .map_err(|e| format!("parse parquet schema: {e}"))?,
        );
        let props = Arc::new(
            WriterProperties::builder()
                .set_compression(Compression::SNAPPY)
                .build(),
        );
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("create temp parquet {}: {e}", tmp_path.display()))?;

        let mut writer = SerializedFileWriter::new(file, schema, props)
            .map_err(|e| format!("init parquet writer: {e}"))?;

        let mut row_group = writer
            .next_row_group()
            .map_err(|e| format!("next parquet row group: {e}"))?;

        let timestamps: Vec<i64> = bars.iter().map(|b| b.timestamp.saturating_mul(1_000)).collect();
        let opens: Vec<f64> = bars.iter().map(|b| b.open).collect();
        let highs: Vec<f64> = bars.iter().map(|b| b.high).collect();
        let lows: Vec<f64> = bars.iter().map(|b| b.low).collect();
        let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
        let volumes: Vec<f64> = bars.iter().map(|b| b.volume).collect();

        if let Some(mut col_writer) = row_group
            .next_column()
            .map_err(|e| format!("open timestamp column: {e}"))?
        {
            if let ColumnWriter::Int64ColumnWriter(typed) = col_writer.untyped() {
                typed
                    .write_batch(&timestamps, None, None)
                    .map_err(|e| format!("write timestamp column: {e}"))?;
            } else {
                return Err("unexpected column writer type for timestamp".into());
            }
            col_writer
                .close()
                .map_err(|e| format!("close timestamp column: {e}"))?;
        }

        for (name, values) in [
            ("open", &opens),
            ("high", &highs),
            ("low", &lows),
            ("close", &closes),
            ("volume", &volumes),
        ] {
            if let Some(mut col_writer) = row_group
                .next_column()
                .map_err(|e| format!("open {name} column: {e}"))?
            {
                if let ColumnWriter::DoubleColumnWriter(typed) = col_writer.untyped() {
                    typed
                        .write_batch(values, None, None)
                        .map_err(|e| format!("write {name} column: {e}"))?;
                } else {
                    return Err(format!("unexpected column writer type for {name}"));
                }
                col_writer
                    .close()
                    .map_err(|e| format!("close {name} column: {e}"))?;
            }
        }

        row_group
            .close()
            .map_err(|e| format!("close parquet row group: {e}"))?;
        writer
            .close()
            .map_err(|e| format!("close parquet file: {e}"))?;

        let sync_file = OpenOptions::new()
            .write(true)
            .open(&tmp_path)
            .map_err(|e| format!("reopen temp parquet {}: {e}", tmp_path.display()))?;
        sync_file
            .sync_all()
            .map_err(|e| format!("fsync temp parquet {}: {e}", tmp_path.display()))?;
        drop(sync_file);

        fs::rename(&tmp_path, path)
            .map_err(|e| format!("rename parquet to {}: {e}", path.display()))
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn oanda_candles_url(
    env: OandaEnv,
    instrument: &str,
    granularity: &str,
    from_ts: Option<i64>,
    count: usize,
) -> String {
    let clamped = count.clamp(1, MAX_OANDA_COUNT);
    let mut url = format!(
        "{}/v3/instruments/{}/candles?granularity={}&price=M&count={}",
        env.base_url(),
        instrument,
        granularity,
        clamped
    );
    if let Some(ts) = from_ts {
        if let Some(dt) = DateTime::<Utc>::from_timestamp(ts, 0) {
            url.push_str("&from=");
            url.push_str(&dt.to_rfc3339());
        }
    }
    url
}

/// Fetch midpoint candles from OANDA v20 REST API.
pub fn fetch_oanda_candles(
    cfg: &OandaConfig,
    instrument: &str,
    granularity: &str,
    from_ts: Option<i64>,
    count: usize,
    timeout_ms: u64,
) -> Result<Vec<Bar>, String> {
    if cfg.token.trim().is_empty() {
        return Err("OANDA_API_TOKEN is missing".to_string());
    }
    let normalized = normalize_oanda_instrument(instrument);
    let url = oanda_candles_url(cfg.environment, &normalized, granularity, from_ts, count);

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms.max(500))))
        .build()
        .new_agent();

    let response = agent
        .get(&url)
        .header("Authorization", &format!("Bearer {}", cfg.token.trim()))
        .header("Accept", "application/json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => {
                format!("OANDA HTTP {code} for {normalized} ({granularity})")
            }
            other => format!("OANDA request failed for {normalized}: {other}"),
        })?;

    let body = response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("failed to read OANDA response body: {e}"))?;

    parse_oanda_candles_json(&body)
}

/// Summary returned after an incremental OANDA -> Parquet sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncSummary {
    pub existing_bars: usize,
    pub fetched_bars: usize,
    pub total_bars: usize,
    pub last_synced_ts: Option<i64>,
}

/// Incrementally sync OANDA candles into a local Parquet file.
///
/// Reads the existing Parquet file (if present) to find the latest UTC
/// timestamp, fetches newer candles (up to `5000` per call), merges &
/// deduplicates (incoming wins on timestamp collision), and writes atomically.
pub fn sync_oanda_to_parquet(
    cfg: &OandaConfig,
    instrument: &str,
    granularity: &str,
    parquet_path: &Path,
    count: usize,
    timeout_ms: u64,
) -> Result<SyncSummary, String> {
    let existing = if parquet_path.exists() {
        read_bars_parquet(parquet_path)?
    } else {
        Vec::new()
    };
    let existing_bars = existing.len();
    let last_ts = existing.last().map(|b| b.timestamp);

    let incoming = fetch_oanda_candles(cfg, instrument, granularity, last_ts, count, timeout_ms)?;
    let fetched_bars = incoming.len();

    let merged = merge_dedup_bars(existing, incoming);
    let total_bars = merged.len();
    let last_synced_ts = merged.last().map(|b| b.timestamp);

    write_bars_parquet_atomic(parquet_path, &merged)?;

    Ok(SyncSummary {
        existing_bars,
        fetched_bars,
        total_bars,
        last_synced_ts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bajang-oanda-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_oanda_instrument_covers_fx_metals_and_cfds() {
        assert_eq!(normalize_oanda_instrument("XAUUSD"), "XAU_USD");
        assert_eq!(normalize_oanda_instrument("xagusd"), "XAG_USD");
        assert_eq!(normalize_oanda_instrument("EURUSD"), "EUR_USD");
        assert_eq!(normalize_oanda_instrument("EUR_USD"), "EUR_USD");
        assert_eq!(normalize_oanda_instrument("gbp/usd"), "GBP_USD");
        assert_eq!(normalize_oanda_instrument("usd-jpy"), "USD_JPY");
        assert_eq!(normalize_oanda_instrument("SPX500"), "SPX500_USD");
        assert_eq!(normalize_oanda_instrument("US500"), "SPX500_USD");
        assert_eq!(normalize_oanda_instrument("NAS100"), "NAS100_USD");
        assert_eq!(normalize_oanda_instrument("DE30"), "DE30_EUR");
        assert_eq!(normalize_oanda_instrument("DE40"), "DE30_EUR");
        assert_eq!(normalize_oanda_instrument("UK100"), "UK100_GBP");
    }

    #[test]
    fn config_prefers_env_then_file_and_errors_when_missing() {
        let dir = temp_dir("cfg");
        let cfg_path = dir.join("config.json");
        fs::write(
            &cfg_path,
            r#"{ "oanda_api_token": "file-token", "oanda_environment": "live" }"#,
        )
        .unwrap();

        let from_env = OandaConfig::load_from(Some(&cfg_path), Some("env-token"), Some("practice"))
            .unwrap();
        assert_eq!(from_env.token, "env-token");
        assert_eq!(from_env.environment, OandaEnv::Practice);

        let from_file = OandaConfig::load_from(Some(&cfg_path), None, None).unwrap();
        assert_eq!(from_file.token, "file-token");
        assert_eq!(from_file.environment, OandaEnv::Live);

        let missing = OandaConfig::load_from(Some(&dir.join("absent.json")), None, None);
        assert!(missing.is_err());
        assert!(missing.unwrap_err().contains("OANDA_API_TOKEN"));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parse_oanda_candles_filters_incomplete_and_malformed() {
        let raw = r#"{
            "instrument": "XAU_USD",
            "granularity": "M5",
            "candles": [
                {
                    "complete": true,
                    "volume": 42,
                    "time": "2024-01-02T10:00:00.000000000Z",
                    "mid": { "o": "2050.10", "h": "2051.50", "l": "2049.80", "c": "2051.20" }
                },
                {
                    "complete": false,
                    "volume": 10,
                    "time": "2024-01-02T10:05:00.000000000Z",
                    "mid": { "o": "2051.20", "h": "2051.40", "l": "2051.00", "c": "2051.10" }
                },
                {
                    "complete": true,
                    "volume": 15,
                    "time": "2024-01-02T10:10:00.000000000Z",
                    "mid": { "o": "NaN", "h": "2052.00", "l": "2050.00", "c": "2051.50" }
                },
                {
                    "complete": true,
                    "volume": 9,
                    "time": "not-a-timestamp",
                    "mid": { "o": "2051.00", "h": "2052.00", "l": "2050.00", "c": "2051.50" }
                },
                {
                    "complete": true,
                    "volume": 88,
                    "time": "2024-01-02T09:55:00.000000000Z",
                    "mid": { "o": "2049.00", "h": "2050.25", "l": "2048.50", "c": "2050.10" }
                }
            ]
        }"#;

        let bars = parse_oanda_candles_json(raw).unwrap();
        assert_eq!(bars.len(), 2);
        // Sorted chronologically.
        assert!(bars[0].timestamp < bars[1].timestamp);
        assert_eq!(bars[0].open, 2049.00);
        assert_eq!(bars[0].volume, 88.0);
        assert_eq!(bars[1].close, 2051.20);
        assert_eq!(bars[1].volume, 42.0);
    }

    #[test]
    fn merge_dedup_bars_sorts_and_prefers_incoming() {
        let existing = vec![
            Bar { timestamp: 200, open: 1.0, high: 2.0, low: 0.5, close: 1.5, volume: 10.0 },
            Bar { timestamp: 100, open: 1.0, high: 1.5, low: 0.9, close: 1.2, volume: 5.0 },
        ];
        let incoming = vec![
            Bar { timestamp: 300, open: 2.0, high: 3.0, low: 1.5, close: 2.5, volume: 20.0 },
            Bar { timestamp: 200, open: 1.1, high: 2.2, low: 0.6, close: 1.9, volume: 99.0 },
        ];

        let merged = merge_dedup_bars(existing, incoming);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].timestamp, 100);
        assert_eq!(merged[1].timestamp, 200);
        assert_eq!(merged[1].close, 1.9);
        assert_eq!(merged[1].volume, 99.0);
        assert_eq!(merged[2].timestamp, 300);
    }

    #[test]
    fn parquet_round_trip_matches_fortress_reader_schema() {
        let dir = temp_dir("parquet");
        let path = dir.join("oanda").join("m5").join("xauusd_m5.parquet");

        let bars = vec![
            Bar { timestamp: 1_704_189_300, open: 2049.0, high: 2050.25, low: 2048.5, close: 2050.1, volume: 88.0 },
            Bar { timestamp: 1_704_189_600, open: 2050.1, high: 2051.5, low: 2049.8, close: 2051.2, volume: 42.0 },
        ];

        write_bars_parquet_atomic(&path, &bars).unwrap();

        // Read back with oanda's own reader.
        let read_back = read_bars_parquet(&path).unwrap();
        assert_eq!(read_back, bars);

        // Also verify Fortress's Parquet reader decodes the exact same file cleanly.
        let fortress_bars = crate::fortress::load_fortress_bars(
            "XAUUSD",
            crate::fortress::StatsWindow::All,
            Some(path.parent().unwrap()),
        )
        .unwrap();
        assert_eq!(fortress_bars, bars);

        // Verify no leftover temp files.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn candles_url_uses_expected_endpoint_and_clamps_count() {
        let url = oanda_candles_url(OandaEnv::Practice, "XAU_USD", "M5", Some(1_704_189_600), 99_999);
        assert!(url.starts_with("https://api-fxpractice.oanda.com/v3/instruments/XAU_USD/candles?"));
        assert!(url.contains("granularity=M5"));
        assert!(url.contains("price=M"));
        assert!(url.contains("count=5000"));
        assert!(url.contains("from=2024-01-02T10:00:00"));

        let live = oanda_candles_url(OandaEnv::Live, "EUR_USD", "H1", None, 0);
        assert!(live.starts_with("https://api-fxtrade.oanda.com/v3/instruments/EUR_USD/candles?"));
        assert!(live.contains("count=1"));
        assert!(!live.contains("&from="));
    }
}
