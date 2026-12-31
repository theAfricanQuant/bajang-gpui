//! Yahoo Finance `/v8/finance/chart` client: URL building, response parsing,
//! and live fetching via `ureq` (synchronous, no tokio).

use std::time::Duration;

use serde_json::Value;

use crate::types::{Bar, DataError, Timeframe};

const YAHOO_CHART_BASE: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";
const USER_AGENT: &str = "bajang-gpui/0.1 (market-data)";
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Percent-encode a symbol for use in a URL path segment. Encodes everything
/// outside RFC 3986 unreserved (`A-Z a-z 0-9 - . _ ~`), so `GC=F` becomes
/// `GC%3DF` and `^TNX` becomes `%5ETNX`.
fn encode_symbol(symbol: &str) -> String {
    let mut out = String::with_capacity(symbol.len());
    for b in symbol.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Build the Yahoo chart URL for a symbol + timeframe.
pub fn yahoo_chart_url(symbol: &str, tf: Timeframe) -> String {
    format!(
        "{base}{symbol}?interval={interval}&range={range}&includePrePost=false&events=div%2Csplit",
        base = YAHOO_CHART_BASE,
        symbol = encode_symbol(symbol),
        interval = tf.yahoo_interval(),
        range = tf.yahoo_range()
    )
}

/// Extract one numeric array field from Yahoo's `indicators.quote[0]`.
fn quote_array<'a>(result: &'a Value, field: &str) -> Option<&'a Vec<Value>> {
    result
        .get("indicators")?
        .get("quote")?
        .get(0)?
        .get(field)?
        .as_array()
}

/// Parse a raw Yahoo `/v8/finance/chart` JSON body into bars.
///
/// Rules:
/// - bars with null/missing/non-finite OHLC are skipped;
/// - null volume defaults to 0.0; non-finite volume drops the bar;
/// - bars are sorted ascending by timestamp, duplicate timestamps deduped
///   with last-wins;
/// - `DataError::Parse` on malformed JSON or a Yahoo error payload;
/// - `DataError::Empty` if nothing valid remains.
pub fn parse_yahoo_chart_json(raw: &str) -> Result<Vec<Bar>, DataError> {
    let root: Value = serde_json::from_str(raw)
        .map_err(|e| DataError::Parse(format!("invalid JSON: {e}")))?;

    let chart = root
        .get("chart")
        .ok_or_else(|| DataError::Parse("missing `chart` object".into()))?;

    if let Some(err) = chart.get("error").filter(|v| !v.is_null()) {
        return Err(DataError::Parse(format!("yahoo error payload: {err}")));
    }

    let result = chart
        .get("result")
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| DataError::Parse("missing `chart.result[0]`".into()))?;

    let timestamps = quote_array(result, "timestamp")
        .or_else(|| result.get("timestamp").and_then(|t| t.as_array()))
        .ok_or_else(|| DataError::Parse("missing timestamp array".into()))?;
    let opens = quote_array(result, "open").ok_or_else(|| DataError::Parse("missing open array".into()))?;
    let highs = quote_array(result, "high").ok_or_else(|| DataError::Parse("missing high array".into()))?;
    let lows = quote_array(result, "low").ok_or_else(|| DataError::Parse("missing low array".into()))?;
    let closes = quote_array(result, "close").ok_or_else(|| DataError::Parse("missing close array".into()))?;
    let volumes = quote_array(result, "volume");

    let n = timestamps.len();
    if n == 0 {
        return Err(DataError::Empty);
    }

    // Last-wins dedupe via ordered map keeps timestamps ascending.
    let mut by_ts = std::collections::BTreeMap::new();
    for (i, ts_value) in timestamps.iter().enumerate() {
        let ts = match ts_value.as_i64() {
            Some(ts) => ts,
            None => continue, // null/missing timestamp: incomplete bar, skip
        };
        let get = |arr: &Vec<Value>| -> Option<f64> {
            arr.get(i).and_then(|v| v.as_f64()).filter(|f| f.is_finite())
        };
        let (Some(open), Some(high), Some(low), Some(close)) =
            (get(opens), get(highs), get(lows), get(closes))
        else {
            continue; // null/missing/non-finite OHLC: skip bar
        };
        let volume = match volumes {
            Some(arr) => match arr.get(i) {
                None | Some(Value::Null) => 0.0, // null volume defaults to 0.0
                Some(v) => match v.as_f64() {
                    Some(vol) if vol.is_finite() => vol,
                    _ => continue, // non-finite volume: incomplete bar
                },
            },
            None => 0.0,
        };
        by_ts.insert(ts, Bar { timestamp: ts, open, high, low, close, volume });
    }

    let bars: Vec<Bar> = by_ts.into_values().collect();
    if bars.is_empty() {
        return Err(DataError::Empty);
    }
    Ok(bars)
}

/// Build a `ureq` agent with explicit timeouts (ureq 3 configures timeouts
/// on the agent, not per request).
fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .timeout_connect(Some(Duration::from_secs(10)))
        .build()
        .new_agent()
}

/// Fetch bars from Yahoo Finance for a symbol + timeframe.
///
/// Enforces the strict routing guard blocking `Forex`, `Metal`, and `Cfd`
/// symbols (returning `DataError::Parse` pointing to Dukascopy/Fortress).
/// Maps HTTP 429 to `DataError::RateLimited`, other non-2xx statuses to
/// `DataError::HttpStatus`, transport failures to `DataError::Network`.
pub fn fetch_yahoo_bars(symbol: &str, tf: Timeframe) -> Result<Vec<Bar>, DataError> {
    crate::catalog::ensure_yahoo_allowed(symbol, crate::catalog::infer_asset_class(symbol))?;
    let url = yahoo_chart_url(symbol, tf);
    let response = http_agent()
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(429) => DataError::RateLimited,
            ureq::Error::StatusCode(code) => DataError::HttpStatus(code),
            other => DataError::Network(other.to_string()),
        })?;

    let mut body = response.into_body();
    let body = body
        .read_to_string()
        .map_err(|e| DataError::Network(format!("failed to read response body: {e}")))?;
    parse_yahoo_chart_json(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{
        "chart": {
            "result": [
                {
                    "meta": { "symbol": "GC=F", "currency": "USD" },
                    "timestamp": [1700000000, 1700000300, 1700000600, 1700000900],
                    "indicators": {
                        "quote": [
                            {
                                "open":  [2000.0, 2001.5, null, 2003.0],
                                "high":  [2002.0, 2003.0, 2004.0, 2005.0],
                                "low":   [1999.0, 2000.0, 2001.0, 2002.0],
                                "close": [2001.0, 2002.0, 2003.5, 2004.0],
                                "volume": [100.0, null, 300.0, 400.0]
                            }
                        ]
                    }
                }
            ],
            "error": null
        }
    }"#;

    #[test]
    fn parses_valid_payload_skips_null_bar_and_null_volume() {
        let bars = parse_yahoo_chart_json(VALID).unwrap();
        // 4 input bars, one has null open -> skipped; one has null volume -> 0.0
        assert_eq!(bars.len(), 3);
        assert_eq!(bars[0].timestamp, 1700000000);
        assert_eq!(bars[0].close, 2001.0);
        assert_eq!(bars[1].timestamp, 1700000300);
        assert_eq!(bars[1].volume, 0.0); // null volume defaults to 0.0
        assert_eq!(bars[2].timestamp, 1700000900);
        // sorted ascending
        for w in bars.windows(2) {
            assert!(w[0].timestamp < w[1].timestamp);
        }
    }

    #[test]
    fn sorts_and_dedupes_last_wins() {
        let raw = r#"{
            "chart": {
                "result": [
                    {
                        "timestamp": [100, 50, 100],
                        "indicators": {
                            "quote": [
                                {
                                    "open":  [1.0, 2.0, 3.0],
                                    "high":  [1.5, 2.5, 3.5],
                                    "low":   [0.5, 1.5, 2.5],
                                    "close": [1.2, 2.2, 3.2],
                                    "volume": [10.0, 20.0, 30.0]
                                }
                            ]
                        }
                    }
                ],
                "error": null
            }
        }"#;
        let bars = parse_yahoo_chart_json(raw).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].timestamp, 50);
        assert_eq!(bars[1].timestamp, 100);
        assert_eq!(bars[1].close, 3.2); // last wins
    }

    #[test]
    fn malformed_json_is_parse_error() {
        assert!(matches!(
            parse_yahoo_chart_json("{not json"),
            Err(DataError::Parse(_))
        ));
        assert!(matches!(
            parse_yahoo_chart_json(r#"{"foo": 1}"#),
            Err(DataError::Parse(_))
        ));
    }

    #[test]
    fn yahoo_error_payload_is_parse_error() {
        let raw = r#"{"chart": {"result": null, "error": {"code": "Not Found", "description": "No data found, symbol may be delisted"}}}"#;
        assert!(matches!(
            parse_yahoo_chart_json(raw),
            Err(DataError::Parse(_))
        ));
    }

    #[test]
    fn all_null_bars_is_empty() {
        let raw = r#"{
            "chart": {
                "result": [
                    {
                        "timestamp": [100, 200],
                        "indicators": {
                            "quote": [
                                {
                                    "open":  [null, null],
                                    "high":  [null, null],
                                    "low":   [null, null],
                                    "close": [null, null],
                                    "volume": [null, null]
                                }
                            ]
                        }
                    }
                ],
                "error": null
            }
        }"#;
        assert_eq!(parse_yahoo_chart_json(raw), Err(DataError::Empty));
    }

    #[test]
    fn empty_timestamp_array_is_empty() {
        let raw = r#"{
            "chart": {
                "result": [
                    {
                        "timestamp": [],
                        "indicators": {
                            "quote": [
                                { "open": [], "high": [], "low": [], "close": [], "volume": [] }
                            ]
                        }
                    }
                ],
                "error": null
            }
        }"#;
        assert_eq!(parse_yahoo_chart_json(raw), Err(DataError::Empty));
    }

    #[test]
    fn url_encodes_special_symbols() {
        let gc = yahoo_chart_url("GC=F", Timeframe::H1);
        assert!(gc.contains("GC%3DF"), "{gc}");
        assert!(gc.contains("interval=60m"), "{gc}");
        let xau = yahoo_chart_url("XAUUSD=X", Timeframe::D1);
        assert!(xau.contains("XAUUSD%3DX"), "{xau}");
        assert!(xau.contains("range=1y"), "{xau}");
        let tnx = yahoo_chart_url("^TNX", Timeframe::M15);
        assert!(tnx.contains("%5ETNX"), "{tnx}");
        assert!(tnx.contains("interval=15m"), "{tnx}");
    }

    #[test]
    fn encode_symbol_leaves_alphanumerics() {
        assert_eq!(encode_symbol("BTC-USD"), "BTC-USD");
        assert_eq!(encode_symbol("a.b_c~d"), "a.b_c~d");
    }

    #[test]
    fn fetch_yahoo_bars_rejects_fx_metal_and_cfd_before_network() {
        for blocked in ["EURUSD", "XAUUSD", "XAGUSD", "SPX500", "NAS100", "DE30", "UK100"] {
            let err = fetch_yahoo_bars(blocked, Timeframe::M5).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("Dukascopy/Fortress"),
                "expected Dukascopy/Fortress hint for {blocked}, got: {msg}"
            );
        }
    }
}
