//! `bajang-data`: free market data for bàjāng-gpui.
//!
//! - [`yahoo`]: Yahoo Finance `/v8/finance/chart` URL builder, parser, and
//!   synchronous fetcher (`ureq`, no tokio).
//! - [`cache`]: atomic, TTL-aware on-disk JSON bar cache.
//! - [`types`]: [`Bar`], [`Timeframe`], [`DataError`].

pub mod cache;
pub mod types;
pub mod yahoo;

pub use cache::FileBarCache;
pub use types::{Bar, DataError, Timeframe};
pub use yahoo::{fetch_yahoo_bars, parse_yahoo_chart_json, yahoo_chart_url};

pub mod fortress;
