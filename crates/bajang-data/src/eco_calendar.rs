//! Public economic calendar fetcher, parser, and in-memory TTL cache.
//!
//! Pure-Rust port of `theAfricanQuant/amber-terminal/lib/fn/eco.js` using the
//! zero-API-key Forex Factory public weekly JSON feed and `ureq` (synchronous,
//! no tokio).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sessions::{datetime_in_tz, DisplayTz};

/// Public Forex Factory weekly economic calendar JSON endpoint.
pub const FOREX_FACTORY_URL: &str = "https://nfs.faireconomy.media/ff_calendar_thisweek.json";

/// Human-readable source label stored on [`EcoSnapshot`].
pub const SOURCE_NAME: &str = "Forex Factory";

/// Default HTTP timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 6_000;

/// Default in-memory cache TTL (15 minutes).
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

/// Window (in seconds) before `now_utc` still considered upcoming/active.
const RECENT_EVENT_WINDOW_SECS: i64 = 300;

const USER_AGENT: &str = "bajang-gpui/0.1 (eco-calendar)";

/// Macro event or headline impact level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EventImpact {
    Low,
    Medium,
    High,
}

impl EventImpact {
    pub const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];

    pub const fn all() -> &'static [Self] {
        &Self::ALL
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}

/// A single scheduled economic calendar event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoEvent {
    pub timestamp_utc: Option<i64>,
    pub day: String,
    pub country: String,
    pub title: String,
    pub impact: EventImpact,
    pub forecast: Option<String>,
    pub previous: Option<String>,
}

/// Snapshot returned by a calendar fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoSnapshot {
    pub events: Vec<EcoEvent>,
    pub fetched_at_utc: i64,
    pub source: String,
}

/// Thread-safe in-memory TTL cache for [`EcoSnapshot`].
pub struct EcoCache {
    ttl: Duration,
    entry: Mutex<Option<(Instant, EcoSnapshot)>>,
}

impl Default for EcoCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_TTL)
    }
}

impl EcoCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entry: Mutex::new(None),
        }
    }

    /// Return the cached snapshot if present and younger than the TTL.
    pub fn get(&self) -> Option<EcoSnapshot> {
        let guard = self.entry.lock().ok()?;
        let (stored_at, snap) = guard.as_ref()?;
        if stored_at.elapsed() < self.ttl {
            Some(snap.clone())
        } else {
            None
        }
    }

    /// Store a snapshot in the cache.
    pub fn insert(&self, snapshot: EcoSnapshot) {
        if let Ok(mut guard) = self.entry.lock() {
            *guard = Some((Instant::now(), snapshot));
        }
    }

    /// Return a fresh cached snapshot, or fetch and cache a new one.
    pub fn get_or_fetch(&self, timeout_ms: u64) -> Result<EcoSnapshot, String> {
        if let Some(cached) = self.get() {
            return Ok(cached);
        }
        let snapshot = fetch_eco_calendar(timeout_ms)?;
        self.insert(snapshot.clone());
        Ok(snapshot)
    }

    /// Clear the cached snapshot.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.entry.lock() {
            *guard = None;
        }
    }
}

fn non_empty_string(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn parse_impact(raw: &str) -> Option<EventImpact> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "high" => Some(EventImpact::High),
        "medium" => Some(EventImpact::Medium),
        "low" => Some(EventImpact::Low),
        _ => None, // Skip "Holiday" and unknown impact values.
    }
}

fn parse_date(raw: Option<&Value>) -> Option<(i64, String)> {
    let s = raw.and_then(Value::as_str).map(str::trim)?;
    if s.is_empty() {
        return None;
    }
    let dt = DateTime::parse_from_rfc3339(s).ok()?;
    let day = dt.date_naive().format("%Y-%m-%d").to_string();
    Some((dt.timestamp(), day))
}

/// Parse the Forex Factory weekly JSON array into chronologically sorted
/// [`EcoEvent`]s.
///
/// Malformed entries (including missing, empty, or invalid RFC 3339 `date`
/// fields), entries with empty titles, and `"Holiday"` (or unknown impact)
/// entries are skipped gracefully. Invalid top-level JSON returns an empty
/// `Vec`.
pub fn parse_forex_factory_json(raw: &str) -> Vec<EcoEvent> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };

    let mut events = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };

        let Some(title) = non_empty_string(obj.get("title")) else {
            continue;
        };

        let Some(impact_raw) = obj.get("impact").and_then(Value::as_str) else {
            continue;
        };
        let Some(impact) = parse_impact(impact_raw) else {
            continue;
        };

        let Some((timestamp_utc, day)) = parse_date(obj.get("date")) else {
            continue;
        };
        let country = non_empty_string(obj.get("country")).unwrap_or_default();
        let forecast = non_empty_string(obj.get("forecast"));
        let previous = non_empty_string(obj.get("previous"));

        events.push(EcoEvent {
            timestamp_utc: Some(timestamp_utc),
            day,
            country,
            title,
            impact,
            forecast,
            previous,
        });
    }

    events.sort_by(|a, b| {
        let ts_ord = match (a.timestamp_utc, b.timestamp_utc) {
            (Some(ta), Some(tb)) => ta.cmp(&tb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        ts_ord
            .then_with(|| a.day.cmp(&b.day))
            .then_with(|| a.title.cmp(&b.title))
    });

    events
}

/// Return events whose `timestamp_utc >= now_utc - 300` (includes releases
/// from the last 5 minutes), ordered chronologically and capped at `limit`.
pub fn upcoming_events(events: &[EcoEvent], now_utc: i64, limit: usize) -> Vec<&EcoEvent> {
    let cutoff = now_utc - RECENT_EVENT_WINDOW_SECS;
    let mut matching: Vec<&EcoEvent> = events
        .iter()
        .filter(|e| e.timestamp_utc.is_some_and(|ts| ts >= cutoff))
        .collect();
    matching.sort_by(|a, b| {
        a.timestamp_utc
            .cmp(&b.timestamp_utc)
            .then_with(|| a.title.cmp(&b.title))
    });
    matching.truncate(limit);
    matching
}

/// Return `High` and `Medium` impact events falling on the current calendar day
/// in `tz`, ordered chronologically.
pub fn today_ring_events(events: &[EcoEvent], now_utc: i64, tz: DisplayTz) -> Vec<&EcoEvent> {
    let today = datetime_in_tz(now_utc, tz).date_naive();
    let mut matching: Vec<&EcoEvent> = events
        .iter()
        .filter(|e| matches!(e.impact, EventImpact::High | EventImpact::Medium))
        .filter(|e| {
            e.timestamp_utc
                .is_some_and(|ts| datetime_in_tz(ts, tz).date_naive() == today)
        })
        .collect();
    matching.sort_by(|a, b| {
        a.timestamp_utc
            .cmp(&b.timestamp_utc)
            .then_with(|| a.title.cmp(&b.title))
    });
    matching
}

fn http_agent(timeout_ms: u64) -> ureq::Agent {
    let timeout = Duration::from_millis(timeout_ms.max(500));
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .build()
        .new_agent()
}

/// Fetch the current week's economic calendar from Forex Factory.
pub fn fetch_eco_calendar(timeout_ms: u64) -> Result<EcoSnapshot, String> {
    let agent = http_agent(timeout_ms);
    let response = agent
        .get(FOREX_FACTORY_URL)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    let body = response
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;

    Ok(EcoSnapshot {
        events: parse_forex_factory_json(&body),
        fetched_at_utc: Utc::now().timestamp(),
        source: SOURCE_NAME.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_event(title: &str, ts: Option<i64>, impact: EventImpact, day: &str) -> EcoEvent {
        EcoEvent {
            timestamp_utc: ts,
            day: day.to_string(),
            country: "USD".to_string(),
            title: title.to_string(),
            impact,
            forecast: None,
            previous: None,
        }
    }

    #[test]
    fn event_impact_metadata_is_stable() {
        assert_eq!(
            EventImpact::all(),
            &[EventImpact::High, EventImpact::Medium, EventImpact::Low]
        );
        assert_eq!(EventImpact::High.label(), "High");
        assert_eq!(EventImpact::Medium.label(), "Medium");
        assert_eq!(EventImpact::Low.label(), "Low");
    }

    #[test]
    fn parses_valid_events_filters_holidays_skips_malformed_and_sorts() {
        let json = r#"[
          {
            "title": "CPI m/m",
            "country": "USD",
            "date": "2026-12-30T13:30:00-05:00",
            "impact": "High",
            "forecast": "0.3%",
            "previous": "0.2%"
          },
          {
            "title": "Bank Holiday",
            "country": "GBP",
            "date": "2026-12-30T00:00:00+00:00",
            "impact": "Holiday",
            "forecast": "",
            "previous": ""
          },
          {
            "title": "Retail Sales m/m",
            "country": "EUR",
            "date": "2026-12-30T10:00:00+00:00",
            "impact": "Medium",
            "forecast": " ",
            "previous": "0.1%"
          },
          {
            "title": "API Weekly Crude Oil Stock",
            "country": "USD",
            "date": "2026-12-30T21:30:00+00:00",
            "impact": "low",
            "forecast": "",
            "previous": "-2.1M"
          },
          {
            "title": "   ",
            "country": "USD",
            "date": "2026-12-30T12:00:00+00:00",
            "impact": "High"
          },
          {
            "title": "Missing Impact",
            "country": "USD",
            "date": "2026-12-30T12:00:00+00:00"
          },
          {
            "title": "Bad Date Event",
            "country": "JPY",
            "date": "not-a-timestamp",
            "impact": "Medium"
          },
          {
            "title": "Empty Date Event",
            "country": "USD",
            "date": "   ",
            "impact": "High"
          },
          {
            "title": "Missing Date Event",
            "country": "EUR",
            "impact": "Low"
          },
          "not-an-object",
          42
        ]"#;

        let events = parse_forex_factory_json(json);
        assert_eq!(events.len(), 3);

        // Chronological order: 10:00Z, 18:30Z (13:30-05:00), 21:30Z.
        // Rows with missing, empty, or invalid RFC 3339 dates are skipped.
        assert_eq!(events[0].title, "Retail Sales m/m");
        assert_eq!(events[0].country, "EUR");
        assert_eq!(events[0].impact, EventImpact::Medium);
        assert_eq!(events[0].day, "2026-12-30");
        assert_eq!(events[0].forecast, None);
        assert_eq!(events[0].previous.as_deref(), Some("0.1%"));

        assert_eq!(events[1].title, "CPI m/m");
        assert_eq!(events[1].country, "USD");
        assert_eq!(events[1].impact, EventImpact::High);
        assert_eq!(events[1].forecast.as_deref(), Some("0.3%"));
        assert_eq!(events[1].previous.as_deref(), Some("0.2%"));
        assert_eq!(
            events[1].timestamp_utc,
            Some(
                DateTime::parse_from_rfc3339("2026-12-30T18:30:00Z")
                    .unwrap()
                    .timestamp()
            )
        );

        assert_eq!(events[2].title, "API Weekly Crude Oil Stock");
        assert_eq!(events[2].impact, EventImpact::Low);
    }

    #[test]
    fn parse_invalid_top_level_json_returns_empty() {
        assert!(parse_forex_factory_json("not json").is_empty());
        assert!(parse_forex_factory_json(r#"{"events": []}"#).is_empty());
        assert!(parse_forex_factory_json("[]").is_empty());
    }

    #[test]
    fn upcoming_events_includes_last_5_min_sorts_and_limits() {
        let now = 1_700_000_000;
        let events = vec![
            make_event("Too Old", Some(now - 301), EventImpact::High, "2023-11-14"),
            make_event("Edge Active", Some(now - 300), EventImpact::High, "2023-11-14"),
            make_event("Later", Some(now + 600), EventImpact::Low, "2023-11-14"),
            make_event("Soon", Some(now + 120), EventImpact::Medium, "2023-11-14"),
            make_event("Undated", None, EventImpact::High, "2023-11-14"),
        ];

        let top2 = upcoming_events(&events, now, 2);
        assert_eq!(top2.len(), 2);
        assert_eq!(top2[0].title, "Edge Active");
        assert_eq!(top2[1].title, "Soon");

        let all = upcoming_events(&events, now, 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].title, "Later");
    }

    #[test]
    fn today_ring_events_respects_timezone_day_boundaries_and_impact() {
        // 2026-12-30 22:00 UTC is:
        //   - UTC:      2026-12-30 22:00
        //   - New York: 2026-12-30 17:00 (EST, UTC-5)
        //   - Tokyo:    2026-12-31 07:00 (JST, UTC+9)
        let now_utc = DateTime::parse_from_rfc3339("2026-12-30T22:00:00Z")
            .unwrap()
            .timestamp();
        let ts_dec30_18z = DateTime::parse_from_rfc3339("2026-12-30T18:00:00Z")
            .unwrap()
            .timestamp();
        let ts_dec30_02z = DateTime::parse_from_rfc3339("2026-12-30T02:00:00Z")
            .unwrap()
            .timestamp();

        let events = vec![
            make_event("Early UTC High", Some(ts_dec30_02z), EventImpact::High, "2026-12-30"),
            make_event("Evening UTC Med", Some(ts_dec30_18z), EventImpact::Medium, "2026-12-30"),
            make_event("Evening UTC Low", Some(ts_dec30_18z), EventImpact::Low, "2026-12-30"),
            make_event("Undated High", None, EventImpact::High, "2026-12-30"),
        ];

        // In UTC, both Dec 30 High & Med appear; Low and undated are excluded.
        let utc_ring = today_ring_events(&events, now_utc, DisplayTz::Utc);
        assert_eq!(utc_ring.len(), 2);
        assert_eq!(utc_ring[0].title, "Early UTC High");
        assert_eq!(utc_ring[1].title, "Evening UTC Med");

        // In New York (UTC-5), 2026-12-30T02:00Z is 2026-12-29 21:00 EST -> excluded!
        // Only 2026-12-30T18:00Z (13:00 EST) is on Dec 30.
        let ny_ring = today_ring_events(&events, now_utc, DisplayTz::NewYork);
        assert_eq!(ny_ring.len(), 1);
        assert_eq!(ny_ring[0].title, "Evening UTC Med");

        // In Tokyo (UTC+9), 2026-12-30T18:00Z is 2026-12-31 03:00 JST -> on Dec 31 (same as now_utc in JST).
        let tyo_ring = today_ring_events(&events, now_utc, DisplayTz::Tokyo);
        assert_eq!(tyo_ring.len(), 1);
        assert_eq!(tyo_ring[0].title, "Evening UTC Med");
    }

    #[test]
    fn eco_cache_respects_ttl_and_clear() {
        let cache = EcoCache::new(Duration::from_secs(60));
        assert!(cache.get().is_none());

        let snap = EcoSnapshot {
            events: vec![make_event("FOMC", Some(1_700_000_000), EventImpact::High, "2023-11-14")],
            fetched_at_utc: 1_700_000_000,
            source: SOURCE_NAME.to_string(),
        };
        cache.insert(snap.clone());
        assert_eq!(cache.get(), Some(snap));

        cache.clear();
        assert!(cache.get().is_none());

        let expired = EcoCache::new(Duration::from_nanos(0));
        expired.insert(EcoSnapshot {
            events: vec![],
            fetched_at_utc: 1_700_000_000,
            source: SOURCE_NAME.to_string(),
        });
        assert!(expired.get().is_none());
    }
}
