//! Pure-Rust zero-key Binance public market-data kline client and incremental Parquet writer.
//!
//! Uses Binance's official public endpoint (`https://data-api.binance.vision/api/v3/klines`),
//! which requires no API key.

use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;

use crate::catalog::{parquet_path_for, DataProvider};
use crate::oanda::{
    merge_dedup_bars, read_bars_parquet, write_bars_parquet_atomic, SyncSummary,
};
use crate::types::Bar;

/// Official zero-key Binance public market-data klines endpoint.
pub const BINANCE_KLINES_URL: &str = "https://data-api.binance.vision/api/v3/klines";

/// Maximum number of klines Binance returns per request.
pub const MAX_BINANCE_LIMIT: usize = 1000;

/// Default spot USDT crypto watchlist for Binance public market data.
pub fn default_binance_watchlist() -> Vec<&'static str> {
    vec![
        "BTCUSDT",
        "ETHUSDT",
        "SOLUSDT",
        "BNBUSDT",
        "XRPUSDT",
        "ADAUSDT",
        "DOGEUSDT",
        "AVAXUSDT",
        "LINKUSDT",
        "DOTUSDT",
    ]
}

/// Normalize a user-facing crypto symbol into Binance spot symbol format.
///
/// Uppercases and strips `-`, `/`, and `_`. A bare `USD` quote suffix
/// (e.g. `"BTC-USD"`, `"eth/usd"`, `"BTCUSD"`) is converted to `USDT`, while
/// existing stablecoin quotes (`USDT`, `USDC`, `BUSD`, `TUSD`, `FDUSD`, `PYUSD`)
/// are preserved as-is.
pub fn normalize_binance_symbol(symbol: &str) -> String {
    let cleaned: String = symbol
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !matches!(c, '-' | '/' | '_'))
        .collect();

    if cleaned.len() > 3
        && cleaned.ends_with("USD")
        && !cleaned.ends_with("BUSD")
        && !cleaned.ends_with("TUSD")
        && !cleaned.ends_with("FDUSD")
        && !cleaned.ends_with("PYUSD")
    {
        return format!("{cleaned}T");
    }
    cleaned
}

/// Build a Binance `/api/v3/klines` request URL.
pub fn binance_klines_url(
    symbol: &str,
    interval: &str,
    limit: usize,
    start_time_ms: Option<i64>,
    end_time_ms: Option<i64>,
) -> String {
    let normalized = normalize_binance_symbol(symbol);
    let clamped = limit.clamp(1, MAX_BINANCE_LIMIT);
    let mut url = format!(
        "{BINANCE_KLINES_URL}?symbol={normalized}&interval={}&limit={clamped}",
        interval.trim()
    );
    if let Some(start) = start_time_ms {
        url.push_str(&format!("&startTime={start}"));
    }
    if let Some(end) = end_time_ms {
        url.push_str(&format!("&endTime={end}"));
    }
    url
}

fn parse_json_f64(value: &Value) -> Option<f64> {
    match value {
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

fn parse_json_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Parse a Binance `/api/v3/klines` JSON payload into chronological,
/// deduplicated [`Bar`] values using the current UTC time to skip any
/// still-forming candle (`closeTimeMs > now_ms`).
pub fn parse_binance_klines_json(raw: &str) -> Result<Vec<Bar>, String> {
    parse_binance_klines_json_with_now(raw, Some(Utc::now().timestamp_millis()))
}

/// Parse a Binance `/api/v3/klines` JSON payload into chronological,
/// deduplicated [`Bar`] values.
///
/// Each element is `[openTimeMs, open, high, low, close, volume, closeTimeMs, ...]`.
/// - Converts `openTimeMs` to UTC epoch seconds.
/// - Reads real executed base-asset trade volume from index `5`.
/// - Skips malformed rows, non-finite/NaN prices, and negative volumes.
/// - When `now_ms` is `Some(now)`, skips incomplete candles with `closeTimeMs > now`.
pub fn parse_binance_klines_json_with_now(
    raw: &str,
    now_ms: Option<i64>,
) -> Result<Vec<Bar>, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid Binance JSON payload: {e}"))?;
    let rows = root
        .as_array()
        .ok_or_else(|| "expected top-level JSON array in Binance klines response".to_string())?;

    let mut bars = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(fields) = row.as_array() else {
            continue;
        };
        if fields.len() < 7 {
            continue;
        }
        let (Some(open_time_ms), Some(close_time_ms)) = (
            parse_json_i64(&fields[0]),
            parse_json_i64(&fields[6]),
        ) else {
            continue;
        };
        if let Some(now) = now_ms {
            if close_time_ms > now {
                continue;
            }
        }
        let (Some(open), Some(high), Some(low), Some(close), Some(volume)) = (
            parse_json_f64(&fields[1]),
            parse_json_f64(&fields[2]),
            parse_json_f64(&fields[3]),
            parse_json_f64(&fields[4]),
            parse_json_f64(&fields[5]),
        ) else {
            continue;
        };
        if volume < 0.0 {
            continue;
        }
        bars.push(Bar {
            timestamp: open_time_ms.div_euclid(1_000),
            open,
            high,
            low,
            close,
            volume,
        });
    }

    Ok(merge_dedup_bars(Vec::new(), bars))
}

/// Fetch klines from Binance's zero-key public market-data endpoint.
pub fn fetch_binance_klines(
    symbol: &str,
    interval: &str,
    limit: usize,
    start_time_ms: Option<i64>,
    end_time_ms: Option<i64>,
    timeout_ms: u64,
) -> Result<Vec<Bar>, String> {
    let normalized = normalize_binance_symbol(symbol);
    let url = binance_klines_url(&normalized, interval, limit, start_time_ms, end_time_ms);

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms.max(500))))
        .build()
        .new_agent();

    let response = agent
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => {
                format!("Binance HTTP {code} for {normalized} ({interval})")
            }
            other => format!("Binance request failed for {normalized}: {other}"),
        })?;

    let body = response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("failed to read Binance response body: {e}"))?;

    parse_binance_klines_json(&body)
}

fn collect_paginated_klines<F>(
    initial_start_ms: Option<i64>,
    now_ms: i64,
    max_pages: usize,
    mut fetch_page: F,
) -> Result<Vec<Bar>, String>
where
    F: FnMut(Option<i64>, i64) -> Result<Vec<Bar>, String>,
{
    let mut incoming = Vec::new();
    let mut cursor_ms = initial_start_ms;
    let pages = max_pages.max(1);

    for _ in 0..pages {
        let page = fetch_page(cursor_ms, now_ms)?;
        let Some(last) = page.last() else {
            break;
        };
        let last_bar_ms = last.timestamp.saturating_mul(1_000);
        if cursor_ms.is_some_and(|c| last_bar_ms < c) {
            break;
        }
        let page_len = page.len();
        incoming.extend(page);
        if page_len < MAX_BINANCE_LIMIT || last_bar_ms >= now_ms {
            break;
        }
        cursor_ms = Some(last_bar_ms.saturating_add(1));
    }

    Ok(incoming)
}

/// Incrementally sync Binance public klines into the canonical local Parquet file:
/// `<data_root>/binance/<base_tf>/<symbol_lower>_<base_tf>.parquet`.
///
/// Reads the existing Parquet file (if present) to find the latest UTC timestamp,
/// paginates forward in 1000-bar chunks (`startTime = last_ts_ms + 1`) up to
/// `max_pages` or `now_ms`, merges & deduplicates (incoming wins on timestamp
/// collision), and writes atomically using the shared OHLCV Parquet schema.
pub fn sync_binance_to_parquet(
    data_root: &Path,
    symbol: &str,
    interval: &str,
    base_tf: &str,
    start_time_ms: Option<i64>,
    max_pages: usize,
    timeout_ms: u64,
) -> Result<SyncSummary, String> {
    let normalized = normalize_binance_symbol(symbol);
    let parquet_path = parquet_path_for(data_root, DataProvider::Binance, base_tf, &normalized);

    let existing = if parquet_path.exists() {
        read_bars_parquet(&parquet_path)?
    } else {
        Vec::new()
    };
    let existing_bars = existing.len();
    let initial_start_ms = existing
        .last()
        .map(|b| b.timestamp.saturating_mul(1_000).saturating_add(1))
        .or(start_time_ms);

    let now_ms = Utc::now().timestamp_millis();
    let incoming = collect_paginated_klines(initial_start_ms, now_ms, max_pages, |start, end| {
        fetch_binance_klines(&normalized, interval, MAX_BINANCE_LIMIT, start, Some(end), timeout_ms)
    })?;
    let fetched_bars = incoming.len();

    let merged = merge_dedup_bars(existing, incoming);
    let total_bars = merged.len();
    let last_synced_ts = merged.last().map(|b| b.timestamp);

    write_bars_parquet_atomic(&parquet_path, &merged)?;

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
    use crate::fortress::{load_fortress_bars, StatsWindow};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bajang-binance-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_watchlist_contains_expected_pairs() {
        let wl = default_binance_watchlist();
        assert_eq!(
            wl,
            vec![
                "BTCUSDT",
                "ETHUSDT",
                "SOLUSDT",
                "BNBUSDT",
                "XRPUSDT",
                "ADAUSDT",
                "DOGEUSDT",
                "AVAXUSDT",
                "LINKUSDT",
                "DOTUSDT",
            ]
        );
    }

    #[test]
    fn normalize_binance_symbol_handles_separators_and_usd_suffix() {
        assert_eq!(normalize_binance_symbol("BTCUSDT"), "BTCUSDT");
        assert_eq!(normalize_binance_symbol("eth-usdt"), "ETHUSDT");
        assert_eq!(normalize_binance_symbol("BTC-USD"), "BTCUSDT");
        assert_eq!(normalize_binance_symbol("sol/usdt"), "SOLUSDT");
        assert_eq!(normalize_binance_symbol("ada_usd"), "ADAUSDT");
        assert_eq!(normalize_binance_symbol("btc/busd"), "BTCBUSD");
        assert_eq!(normalize_binance_symbol("eth-usdc"), "ETHUSDC");
        assert_eq!(normalize_binance_symbol("USD"), "USD");
    }

    #[test]
    fn binance_klines_url_builds_expected_query_params() {
        assert_eq!(
            binance_klines_url("btc-usd", "5m", 2000, Some(1_700_000_000_000), Some(1_700_000_900_000)),
            "https://data-api.binance.vision/api/v3/klines?symbol=BTCUSDT&interval=5m&limit=1000&startTime=1700000000000&endTime=1700000900000"
        );
        assert_eq!(
            binance_klines_url("ETH/USDT", "1h", 0, None, None),
            "https://data-api.binance.vision/api/v3/klines?symbol=ETHUSDT&interval=1h&limit=1"
        );
    }

    #[test]
    fn parse_binance_klines_json_parses_volume_and_filters_bad_and_incomplete_rows() {
        let now_ms = 1_700_000_600_000i64;
        let payload = r#"[
            [1700000000000, "35000.1", "35100.5", "34950.0", "35050.25", "123.456", 1700000299999, "4321000.0", 420, "60.0", "2100000.0", "0"],
            [1700000300000, "35050.25", "35200.0", "35000.0", "35150.75", "98.765", 1700000599999, "3460000.0", 310, "50.0", "1750000.0", "0"],
            [1700000600000, "35150.75", "35180.0", "35140.0", "35170.0", "12.5", 1700000899999, "439000.0", 55, "6.0", "210000.0", "0"],
            [1700000900000, "NaN", "35200.0", "35100.0", "35150.0", "10.0", 1700000999999],
            [1700000900000, "35100.0", "35200.0", "35100.0", "35150.0", "-1.0", 1700000999999],
            ["bad-ts", "1", "2", "0.5", "1.5", "10", 1700000500000],
            [1700000000000, "1", "2"],
            {"not": "an array"}
        ]"#;

        let bars = parse_binance_klines_json_with_now(payload, Some(now_ms)).unwrap();
        assert_eq!(bars.len(), 2);

        assert_eq!(bars[0].timestamp, 1_700_000_000);
        assert_eq!(bars[0].open, 35000.1);
        assert_eq!(bars[0].high, 35100.5);
        assert_eq!(bars[0].low, 34950.0);
        assert_eq!(bars[0].close, 35050.25);
        assert_eq!(bars[0].volume, 123.456);

        assert_eq!(bars[1].timestamp, 1_700_000_300);
        assert_eq!(bars[1].volume, 98.765);

        // When now_ms is None, the third valid row is also included.
        let all_valid = parse_binance_klines_json_with_now(payload, None).unwrap();
        assert_eq!(all_valid.len(), 3);
        assert_eq!(all_valid[2].timestamp, 1_700_000_600);
    }

    #[test]
    fn parse_binance_klines_json_rejects_invalid_top_level_shape() {
        assert!(parse_binance_klines_json("not json").is_err());
        assert!(parse_binance_klines_json(r#"{"code": -1121}"#).is_err());
    }

    #[test]
    fn collect_paginated_klines_advances_cursor_and_respects_max_pages() {
        let mut seen_starts = Vec::new();
        let bars = collect_paginated_klines(Some(1_000_000), 10_000_000, 3, |start, _end| {
            seen_starts.push(start);
            let base_ts = start.unwrap() / 1_000;
            let page = (0..MAX_BINANCE_LIMIT as i64)
                .map(|i| Bar {
                    timestamp: base_ts + i,
                    open: 100.0,
                    high: 101.0,
                    low: 99.0,
                    close: 100.5,
                    volume: 5.0,
                })
                .collect();
            Ok(page)
        })
        .unwrap();

        assert_eq!(bars.len(), MAX_BINANCE_LIMIT * 3);
        assert_eq!(
            seen_starts,
            vec![
                Some(1_000_000),
                Some(1_999_001),
                Some(2_998_001),
            ]
        );
    }

    #[test]
    fn parquet_round_trip_readable_by_oanda_and_fortress_readers() {
        let dir = temp_dir("parquet");
        let parquet_path = parquet_path_for(&dir, DataProvider::Binance, "m5", "BTCUSDT");

        let bars = vec![
            Bar {
                timestamp: 1_700_000_000,
                open: 35000.0,
                high: 35100.0,
                low: 34950.0,
                close: 35050.0,
                volume: 42.5,
            },
            Bar {
                timestamp: 1_700_000_300,
                open: 35050.0,
                high: 35200.0,
                low: 35020.0,
                close: 35180.0,
                volume: 67.25,
            },
        ];

        write_bars_parquet_atomic(&parquet_path, &bars).unwrap();

        // Read back with shared oanda reader.
        let read_back = read_bars_parquet(&parquet_path).unwrap();
        assert_eq!(read_back, bars);

        // Read back with fortress reader using the exact same canonical filename.
        let fortress_dir = parquet_path.parent().unwrap();
        let fortress_bars = load_fortress_bars("BTCUSDT", StatsWindow::All, Some(fortress_dir)).unwrap();
        assert_eq!(fortress_bars, bars);

        // Ensure no leftover temp files remain.
        let leftovers: Vec<_> = fs::read_dir(fortress_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

        fs::remove_dir_all(&dir).unwrap();
    }
}
