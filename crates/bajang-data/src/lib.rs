//! `bajang-data`: free market data for bàjāng-gpui.
//!
//! - [`binance`]: zero-key Binance public market-data kline client and atomic Parquet writer.
//! - [`catalog`]: unified local source registry (`catalog.json`) and provider routing.
//! - [`oanda`]: OANDA v20 Practice/Live candle client and atomic Parquet writer.
//! - [`yahoo`]: Yahoo Finance `/v8/finance/chart` URL builder, parser, and
//!   synchronous fetcher (`ureq`, no tokio).
//! - [`cache`]: atomic, TTL-aware on-disk JSON bar cache.
//! - [`eco_calendar`]: public economic calendar fetcher, parser, and TTL cache.
//! - [`news_feed`]: public RSS news feed fetcher, parser, and TTL cache.
//! - [`sessions`]: DST-aware market session schedules, clocks, and countdowns.
//! - [`types`]: [`Bar`], [`Timeframe`], [`DataError`].

pub mod binance;
pub mod cache;
pub mod catalog;
pub mod eco_calendar;
pub mod fortress;
pub mod news_feed;
pub mod oanda;
pub mod sessions;
pub mod types;
pub mod yahoo;

pub use cache::FileBarCache;
pub use types::{Bar, DataError, Timeframe};
pub use yahoo::{fetch_yahoo_bars, parse_yahoo_chart_json, yahoo_chart_url};
