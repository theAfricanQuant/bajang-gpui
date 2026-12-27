//! Formula-free open-core JSON contract shared between `bajang-gpui` and the
//! optional `bajang-quant` sidecar binary.
//!
//! This module deliberately carries **zero** dependencies on any private
//! strategy, indicator, or backtest engine crate.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Current semantic version of the `bajang-quant` JSON wire contract.
pub const SCHEMA_VERSION: &str = "0.2.0";

/// Public metadata describing a registered strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub params_schema: Value,
    pub overlay_kinds: Vec<String>,
}

/// Optional inclusive/exclusive UTC date range filter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DateRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<DateTime<Utc>>,
}

/// Execution cost parameters on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CostParams {
    #[serde(default)]
    pub spread: f64,
    #[serde(default)]
    pub commission_per_side: f64,
    #[serde(default)]
    pub slippage: f64,
}

/// Request payload accepted by `bajang-quant run-json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineRequest {
    pub tickers: Vec<String>,
    pub strategy_ids: Vec<String>,
    #[serde(default)]
    pub date_range: Option<DateRange>,
    #[serde(default = "default_session")]
    pub session: String,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default = "default_ambiguity_policy")]
    pub ambiguity_policy: String,
    #[serde(default)]
    pub costs: CostParams,
    #[serde(default = "default_initial_cash")]
    pub initial_cash: f64,
}

fn default_session() -> String {
    "utc_daily".to_string()
}

fn default_ambiguity_policy() -> String {
    "ohlc".to_string()
}

fn default_initial_cash() -> f64 {
    100_000.0
}

/// Response payload emitted by `bajang-quant run-json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineResponse {
    pub schema_version: String,
    pub results: Vec<StrategyRunResult>,
}

/// Result of running one strategy on one ticker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyRunResult {
    pub ticker: String,
    pub strategy_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_split_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub summary: Value,
    pub robustness: Value,
    pub verdict: String,
    pub trades: Value,
    pub equity: Value,
    pub chart_payload: ChartPayload,
}

/// Generic 4-primitive drawing payload consumable by any charting frontend.
///
/// Terminology note: IB state bands use `"Bullish IB"` / `"Bearish IB"`
/// (roles `"bullish_ib"` / `"bearish_ib"`), never color-based names.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChartPayload {
    pub segments: Vec<ChartSegment>,
    pub bands: Vec<ChartBand>,
    pub markers: Vec<ChartMarker>,
    pub series: Vec<ChartSeries>,
}

/// Horizontal line segment from `t0` to `t1` at a constant `price`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSegment {
    pub t0: DateTime<Utc>,
    pub t1: DateTime<Utc>,
    pub price: f64,
    pub label: String,
    /// Semantic role, e.g. `"ibh"`, `"ibl"`, `"upper"`, `"lower"`, `"base_price"`,
    /// `"ib_ext_upper"`, `"ib_ext_lower"`.
    pub role: String,
}

/// Shaded rectangular band spanning `[t0, t1]` × `[y_low, y_high]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartBand {
    pub t0: DateTime<Utc>,
    pub t1: DateTime<Utc>,
    pub y_low: f64,
    pub y_high: f64,
    pub label: String,
    /// Semantic role, e.g. `"ib_formation"`, `"bullish_ib"`, `"bearish_ib"`, `"no_trade"`.
    pub role: String,
}

/// Point marker (e.g. trade entry/exit arrow) on the price axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartMarker {
    pub ts_utc: DateTime<Utc>,
    pub price: f64,
    pub side: String,
    pub label: String,
}

/// Optional named continuous overlay series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    pub points: Vec<(DateTime<Utc>, f64)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn engine_request_defaults_match_contract() {
        let raw = json!({
            "tickers": ["XAUUSD"],
            "strategy_ids": ["ib_breakout"]
        });

        let req: EngineRequest = serde_json::from_value(raw).expect("deserialize request");
        assert_eq!(req.tickers, vec!["XAUUSD"]);
        assert_eq!(req.strategy_ids, vec!["ib_breakout"]);
        assert_eq!(req.date_range, None);
        assert_eq!(req.session, "utc_daily");
        assert!(req.params.is_empty());
        assert_eq!(req.ambiguity_policy, "ohlc");
        assert_eq!(req.costs, CostParams::default());
        assert_eq!(req.initial_cash, 100_000.0);
    }

    #[test]
    fn date_range_skips_none_fields_on_serialize() {
        let range = DateRange {
            start: Some(Utc.with_ymd_and_hms(2025, 1, 2, 0, 0, 0).unwrap()),
            end: None,
        };
        let encoded = serde_json::to_value(&range).expect("serialize DateRange");
        assert!(encoded.get("start").is_some());
        assert!(encoded.get("end").is_none());
    }

    #[test]
    fn strategy_descriptor_round_trip() {
        let descriptor = StrategyDescriptor {
            id: "ib_retest".to_string(),
            name: "IB Retest".to_string(),
            description: "Trades retests of Bullish IB / Bearish IB levels.".to_string(),
            category: "intraday".to_string(),
            params_schema: json!({
                "type": "object",
                "properties": {
                    "min_rr": { "type": "number", "default": 2.0 }
                }
            }),
            overlay_kinds: vec!["segments".to_string(), "bands".to_string()],
        };

        let encoded = serde_json::to_string(&descriptor).expect("serialize descriptor");
        let decoded: StrategyDescriptor =
            serde_json::from_str(&encoded).expect("deserialize descriptor");
        assert_eq!(decoded, descriptor);
    }

    #[test]
    fn engine_response_and_chart_payload_round_trip() {
        let t0 = Utc.with_ymd_and_hms(2025, 3, 10, 14, 30, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2025, 3, 10, 16, 0, 0).unwrap();

        let response = EngineResponse {
            schema_version: SCHEMA_VERSION.to_string(),
            results: vec![StrategyRunResult {
                ticker: "NQ".to_string(),
                strategy_id: "ib_demo".to_string(),
                params: Some(json!({ "ib_mode": "both", "ib_bars": 12, "stop_r": 0.25 })),
                is_split_index: Some(1),
                run_meta: None,
                data_source: None,
                warning: None,
                summary: json!({ "net_pnl": 1250.5, "trades": 4 }),
                robustness: json!({ "score": 0.82 }),
                verdict: "pass".to_string(),
                trades: json!([{ "side": "long", "pnl": 400.0 }]),
                equity: json!([[1741617000, 100000.0], [1741622400, 101250.5]]),
                chart_payload: ChartPayload {
                    segments: vec![ChartSegment {
                        t0,
                        t1,
                        price: 20150.25,
                        label: "IBH".to_string(),
                        role: "ibh".to_string(),
                    }],
                    bands: vec![
                        ChartBand {
                            t0,
                            t1,
                            y_low: 20100.0,
                            y_high: 20150.25,
                            label: "Bullish IB".to_string(),
                            role: "bullish_ib".to_string(),
                        },
                        ChartBand {
                            t0,
                            t1,
                            y_low: 20050.0,
                            y_high: 20100.0,
                            label: "Bearish IB".to_string(),
                            role: "bearish_ib".to_string(),
                        },
                    ],
                    markers: vec![ChartMarker {
                        ts_utc: t0,
                        price: 20151.0,
                        side: "long".to_string(),
                        label: "Entry".to_string(),
                    }],
                    series: vec![ChartSeries {
                        name: "mid".to_string(),
                        points: vec![(t0, 20125.0), (t1, 20140.0)],
                    }],
                },
            }],
        };

        let encoded = serde_json::to_string(&response).expect("serialize response");
        let decoded: EngineResponse =
            serde_json::from_str(&encoded).expect("deserialize response");
        assert_eq!(decoded, response);

        let value: Value = serde_json::from_str(&encoded).expect("parse as Value");
        assert_eq!(value["schema_version"], "0.2.0");
        assert_eq!(
            value["results"][0]["chart_payload"]["bands"][0]["label"],
            "Bullish IB"
        );
        assert_eq!(
            value["results"][0]["chart_payload"]["bands"][1]["label"],
            "Bearish IB"
        );
    }

    #[test]
    fn strategy_run_result_optional_meta_fields_backwards_compatible() {
        let omitted = json!({
            "ticker": "US500",
            "strategy_id": "volatility_breakout",
            "summary": { "net_pnl": 100.0 },
            "robustness": {},
            "verdict": "Screened",
            "trades": [],
            "equity": [],
            "chart_payload": { "segments": [], "bands": [], "markers": [], "series": [] }
        });
        let decoded_omitted: StrategyRunResult =
            serde_json::from_value(omitted).expect("deserialize without meta");
        assert!(decoded_omitted.run_meta.is_none());
        assert!(decoded_omitted.data_source.is_none());
        assert!(decoded_omitted.warning.is_none());
        assert_eq!(decoded_omitted.verdict, "Screened");

        let present = json!({
            "ticker": "US500",
            "strategy_id": "volatility_breakout",
            "run_meta": {
                "bars": 1001089,
                "period": "2016–2026",
                "session": "utc_daily",
                "is_fraction": 0.7,
                "initial_cash": 100000.0
            },
            "data_source": "synthetic",
            "warning": "Synthetic fallback data used for US500",
            "summary": { "net_pnl": 250.0 },
            "robustness": {},
            "verdict": "Screened",
            "trades": [],
            "equity": [],
            "chart_payload": { "segments": [], "bands": [], "markers": [], "series": [] }
        });
        let decoded_present: StrategyRunResult =
            serde_json::from_value(present).expect("deserialize with meta");
        assert_eq!(
            decoded_present.run_meta.as_ref().and_then(|v| v["bars"].as_u64()),
            Some(1_001_089)
        );
        assert_eq!(decoded_present.data_source.as_deref(), Some("synthetic"));
        assert_eq!(
            decoded_present.warning.as_deref(),
            Some("Synthetic fallback data used for US500")
        );
    }
}
