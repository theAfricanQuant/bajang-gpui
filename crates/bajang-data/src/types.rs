//! Core market-data types: a single OHLCV bar, supported timeframes with
//! Yahoo Finance interval/range mappings, and the crate-wide error type.

use serde::{Deserialize, Serialize};

/// One OHLCV bar. `timestamp` is Unix epoch seconds (UTC), matching Yahoo's
/// `/v8/finance/chart` output. All fields are guaranteed finite after
/// parsing (the parser rejects NaN/Inf).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub timestamp: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

/// Supported candle intervals. Each maps to a Yahoo Finance `interval`
/// parameter and a sensible default `range` for recent history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Timeframe {
    M5,
    M15,
    H1,
    H4,
    D1,
}

impl Timeframe {
    /// Yahoo `interval=` query value.
    pub fn yahoo_interval(self) -> &'static str {
        match self {
            Timeframe::M5 => "5m",
            Timeframe::M15 => "15m",
            Timeframe::H1 => "60m",
            Timeframe::H4 => "4h",
            Timeframe::D1 => "1d",
        }
    }

    /// Yahoo `range=` query value: enough recent history for a trading UI
    /// without pulling the full downloadable span.
    pub fn yahoo_range(self) -> &'static str {
        match self {
            Timeframe::M5 => "5d",
            Timeframe::M15 => "1mo",
            Timeframe::H1 => "3mo",
            Timeframe::H4 => "6mo",
            Timeframe::D1 => "1y",
        }
    }

    /// Stable lowercase key fragment, e.g. `"m15"` (used by the cache).
    pub fn key(self) -> &'static str {
        match self {
            Timeframe::M5 => "m5",
            Timeframe::M15 => "m15",
            Timeframe::H1 => "h1",
            Timeframe::H4 => "h4",
            Timeframe::D1 => "d1",
        }
    }
}

/// All failure modes of the data layer. Nothing here is silently swallowed:
/// callers must handle it or propagate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataError {
    /// Non-2xx HTTP status from Yahoo.
    HttpStatus(u16),
    /// HTTP 429: Yahoo is throttling us.
    RateLimited,
    /// Transport-level failure (DNS, connect, TLS, timeout, body read).
    Network(String),
    /// Payload was not valid JSON, or did not match Yahoo's chart shape.
    Parse(String),
    /// Request succeeded but yielded zero usable bars.
    Empty,
    /// Local cache read/write/rename failure.
    CacheIo(String),
}

impl std::fmt::Display for DataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DataError::HttpStatus(code) => write!(f, "HTTP status {code}"),
            DataError::RateLimited => write!(f, "rate limited (HTTP 429)"),
            DataError::Network(msg) => write!(f, "network error: {msg}"),
            DataError::Parse(msg) => write!(f, "parse error: {msg}"),
            DataError::Empty => write!(f, "no bars returned"),
            DataError::CacheIo(msg) => write!(f, "cache I/O error: {msg}"),
        }
    }
}

impl std::error::Error for DataError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeframe_yahoo_mappings() {
        assert_eq!(Timeframe::M5.yahoo_interval(), "5m");
        assert_eq!(Timeframe::M15.yahoo_interval(), "15m");
        assert_eq!(Timeframe::H1.yahoo_interval(), "60m");
        assert_eq!(Timeframe::D1.yahoo_interval(), "1d");
        assert!(!Timeframe::M5.yahoo_range().is_empty());
        assert_eq!(Timeframe::H1.key(), "h1");
    }

    #[test]
    fn error_display_is_human_readable() {
        assert_eq!(DataError::HttpStatus(500).to_string(), "HTTP status 500");
        assert_eq!(DataError::RateLimited.to_string(), "rate limited (HTTP 429)");
        assert_eq!(DataError::Empty.to_string(), "no bars returned");
    }
}
