//! Public RSS news feed fetcher, parser, and in-memory TTL cache.
//!
//! Native Rust port of MIT-licensed `amber-terminal/lib/fn/top.js` using
//! zero-API-key public RSS feeds and `ureq` (synchronous, no tokio).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::eco_calendar::EventImpact;

/// Default per-feed HTTP timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 6_000;

/// Default maximum number of merged news items returned.
pub const DEFAULT_NEWS_LIMIT: usize = 80;

/// Default in-memory cache TTL (4 minutes).
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(240);

const USER_AGENT: &str = "bajang-gpui/0.1 (news-feed)";

const GOOGLE_NEWS_FALLBACK_URL: &str =
    "https://news.google.com/rss/headlines/section/topic/BUSINESS?hl=en-US&gl=US&ceid=US:en";

/// Feed category group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NewsGroup {
    All,
    Econ,
    Tech,
    Crypto,
}

impl NewsGroup {
    pub const ALL: [Self; 4] = [Self::All, Self::Econ, Self::Tech, Self::Crypto];

    pub const fn all() -> &'static [Self] {
        &Self::ALL
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Econ => "Econ",
            Self::Tech => "Tech",
            Self::Crypto => "Crypto",
        }
    }

    fn feeds(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::All => &[
                (
                    "CNBC Markets",
                    "https://search.cnbc.com/rs/search/combinedcms/view.xml?partnerId=wrss01&id=100003114",
                ),
                (
                    "WSJ Markets",
                    "https://feeds.content.dowjones.io/public/rss/RSSMarketsMain",
                ),
                (
                    "MarketWatch",
                    "https://feeds.content.dowjones.io/public/rss/mw_topstories",
                ),
                ("FT Markets", "https://www.ft.com/markets?format=rss"),
                (
                    "Bloomberg Markets",
                    "https://feeds.bloomberg.com/markets/news.rss",
                ),
                (
                    "Nasdaq Markets",
                    "https://www.nasdaq.com/feed/rssoutbound?category=Markets",
                ),
            ],
            Self::Econ => &[
                (
                    "CNBC Econ",
                    "https://search.cnbc.com/rs/search/combinedcms/view.xml?partnerId=wrss01&id=20910258",
                ),
                (
                    "Bloomberg Economics",
                    "https://feeds.bloomberg.com/economics/news.rss",
                ),
                (
                    "FT Global Economy",
                    "https://www.ft.com/global-economy?format=rss",
                ),
                (
                    "Federal Reserve",
                    "https://www.federalreserve.gov/feeds/press_all.xml",
                ),
            ],
            Self::Tech => &[
                (
                    "CNBC Tech",
                    "https://search.cnbc.com/rs/search/combinedcms/view.xml?partnerId=wrss01&id=19854910",
                ),
                (
                    "WSJ Tech",
                    "https://feeds.content.dowjones.io/public/rss/RSSWSJD",
                ),
                (
                    "Bloomberg Tech",
                    "https://feeds.bloomberg.com/technology/news.rss",
                ),
                ("FT Tech", "https://www.ft.com/technology?format=rss"),
            ],
            Self::Crypto => &[
                ("Cointelegraph", "https://cointelegraph.com/rss"),
                ("Decrypt", "https://decrypt.co/feed"),
                (
                    "CoinDesk",
                    "https://www.coindesk.com/arc/outboundfeeds/rss",
                ),
                (
                    "Bloomberg Crypto",
                    "https://feeds.bloomberg.com/crypto/news.rss",
                ),
            ],
        }
    }
}

/// A single parsed news headline item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
    pub source: String,
    pub timestamp_utc: Option<i64>,
}

impl NewsItem {
    /// Classify this headline's macro market impact using [`classify_headline_impact`].
    pub fn impact(&self) -> Option<EventImpact> {
        classify_headline_impact(&self.title, &self.source)
    }
}

const HIGH_IMPACT_TRIGGERS: &[&str] = &[
    "fomc",
    "cpi",
    "nonfarm",
    "non-farm",
    "payrolls",
    "nfp",
    "rate decision",
    "interest rate",
    "rate hike",
    "rate cut",
    "powell",
    "ecb decision",
    "boe decision",
    "boj",
    "pce",
    "gdp",
    "inflation surge",
    "emergency",
];

const MEDIUM_IMPACT_TRIGGERS: &[&str] = &[
    "inflation",
    "fed",
    "jobs report",
    "unemployment",
    "pmi",
    "ism",
    "retail sales",
    "treasury",
    "yield",
    "tariff",
    "oil surge",
    "gold surges",
    "ecb",
    "boe",
];

fn contains_word_or_phrase(lower_haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    let bytes = lower_haystack.as_bytes();
    while let Some(rel) = lower_haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + needle.len();
    }
    false
}

/// Classify a news headline's macro market impact level.
///
/// Returns `Some(EventImpact::High)` for Federal Reserve official press
/// releases or major macro triggers (FOMC, CPI, NFP, rate decisions, etc.),
/// `Some(EventImpact::Medium)` for secondary macro triggers (inflation, Fed,
/// PMI, yields, tariffs, etc.), and `None` for routine headlines.
pub fn classify_headline_impact(title: &str, source: &str) -> Option<EventImpact> {
    if source.to_ascii_lowercase().contains("federal reserve") {
        return Some(EventImpact::High);
    }

    let lower_title = title.to_ascii_lowercase();
    if HIGH_IMPACT_TRIGGERS
        .iter()
        .any(|term| contains_word_or_phrase(&lower_title, term))
    {
        return Some(EventImpact::High);
    }

    if MEDIUM_IMPACT_TRIGGERS
        .iter()
        .any(|term| contains_word_or_phrase(&lower_title, term))
    {
        return Some(EventImpact::Medium);
    }

    None
}

/// Snapshot returned for a [`NewsGroup`] fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsSnapshot {
    pub group: NewsGroup,
    pub items: Vec<NewsItem>,
    pub fetched_at_utc: i64,
    pub used_fallback: bool,
    pub failed_sources: Vec<String>,
}

/// Thread-safe in-memory TTL cache for [`NewsSnapshot`]s.
pub struct NewsCache {
    ttl: Duration,
    entries: Mutex<HashMap<NewsGroup, (Instant, NewsSnapshot)>>,
}

impl Default for NewsCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_TTL)
    }
}

impl NewsCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Return a cached snapshot if present and younger than the TTL.
    pub fn get(&self, group: NewsGroup) -> Option<NewsSnapshot> {
        let guard = self.entries.lock().ok()?;
        let (stored_at, snap) = guard.get(&group)?;
        if stored_at.elapsed() < self.ttl {
            Some(snap.clone())
        } else {
            None
        }
    }

    /// Store a snapshot in the cache under its group.
    pub fn insert(&self, snapshot: NewsSnapshot) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert(snapshot.group, (Instant::now(), snapshot));
        }
    }

    /// Return a fresh cached snapshot, or fetch and cache a new one.
    pub fn get_or_fetch(&self, group: NewsGroup, timeout_ms: u64) -> NewsSnapshot {
        if let Some(cached) = self.get(group) {
            return cached;
        }
        let snapshot = fetch_group(group, timeout_ms);
        self.insert(snapshot.clone());
        snapshot
    }

    /// Clear all cached snapshots.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

/// Unescape common named HTML/XML entities and numeric (`&#...;`, `&#x...;`)
/// entities in a single pass. Out-of-range numeric entities are left literal.
pub fn unescape_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];

        if let Some(semi_idx) = after_amp.find(';') {
            let entity = &after_amp[..semi_idx];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi_idx + 1..];
                continue;
            }
        }

        out.push('&');
        rest = after_amp;
    }

    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    let lower = entity.to_ascii_lowercase();
    let named = match lower.as_str() {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some(" "),
        "rsquo" => Some("\u{2019}"),
        "lsquo" => Some("\u{2018}"),
        "rdquo" => Some("\u{201D}"),
        "ldquo" => Some("\u{201C}"),
        "ndash" => Some("\u{2013}"),
        "mdash" => Some("\u{2014}"),
        "hellip" => Some("\u{2026}"),
        _ => None,
    };
    if let Some(s) = named {
        return Some(s.to_string());
    }

    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }

    if let Some(dec) = entity.strip_prefix('#') {
        if dec.is_empty() || !dec.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }

    None
}

/// Extract the inner text of the first matching `<tag ...>...</tag>` block
/// (case-insensitive) and unwrap a single `<![CDATA[...]]>` wrapper if present.
fn extract_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let open_needle = format!("<{}", tag.to_ascii_lowercase());
    let mut search_from = 0;

    while let Some(rel) = lower[search_from..].find(&open_needle) {
        let start = search_from + rel;
        let after_name = start + open_needle.len();
        let next_byte = xml.as_bytes().get(after_name).copied();
        let valid_boundary = matches!(next_byte, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/'));
        if !valid_boundary {
            search_from = after_name;
            continue;
        }

        let open_end_rel = xml[after_name..].find('>')?;
        let open_end = after_name + open_end_rel;
        if xml.as_bytes().get(open_end.saturating_sub(1)) == Some(&b'/') {
            return None;
        }
        let content_start = open_end + 1;

        let close_needle = format!("</{}>", tag.to_ascii_lowercase());
        let close_rel = lower[content_start..].find(&close_needle)?;
        let content_end = content_start + close_rel;
        return Some(strip_cdata(xml[content_start..content_end].trim()));
    }

    None
}

fn strip_cdata(raw: &str) -> &str {
    if let Some(inner) = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        inner.trim()
    } else {
        raw
    }
}

/// Collect all `<item ...>...</item>` inner slices from an RSS XML document.
fn split_items(xml: &str) -> Vec<&str> {
    let lower = xml.to_ascii_lowercase();
    let mut items = Vec::new();
    let mut pos = 0;

    while let Some(rel) = lower[pos..].find("<item") {
        let start = pos + rel;
        let after = start + 5;
        let next = xml.as_bytes().get(after).copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            pos = after;
            continue;
        }
        let Some(open_end_rel) = xml[after..].find('>') else {
            break;
        };
        let content_start = after + open_end_rel + 1;
        let Some(close_rel) = lower[content_start..].find("</item>") else {
            break;
        };
        let content_end = content_start + close_rel;
        items.push(&xml[content_start..content_end]);
        pos = content_end + 7;
    }

    items
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_valid_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn parse_rfc2822_utc(raw: &str) -> Option<i64> {
    DateTime::parse_from_rfc2822(raw.trim())
        .ok()
        .map(|dt| dt.timestamp())
}

/// Parse an RSS XML document into [`NewsItem`]s attributed to `source`.
///
/// Entries missing a non-empty title or a valid `http://`/`https://` link are
/// dropped. Invalid or missing `<pubDate>` values map to `timestamp_utc: None`.
pub fn parse_rss(xml: &str, source: &str) -> Vec<NewsItem> {
    let mut out = Vec::new();

    for block in split_items(xml) {
        let Some(raw_title) = extract_tag(block, "title") else {
            continue;
        };
        let title = normalize_whitespace(&unescape_html_entities(raw_title));
        if title.is_empty() {
            continue;
        }

        let Some(raw_url) = extract_tag(block, "link") else {
            continue;
        };
        let url = unescape_html_entities(raw_url).trim().to_string();
        if !is_valid_http_url(&url) {
            continue;
        }

        let timestamp_utc = extract_tag(block, "pubDate").and_then(parse_rfc2822_utc);

        out.push(NewsItem {
            title,
            url,
            source: source.to_string(),
            timestamp_utc,
        });
    }

    out
}

/// Parse a Google News RSS feed, moving a trailing `" - Publisher"` suffix
/// (2–40 chars, no hyphens) from each item's title into its `source` field.
pub fn parse_google_news(xml: &str) -> Vec<NewsItem> {
    let mut items = parse_rss(xml, "Google News");
    for item in &mut items {
        if let Some((headline, publisher)) = item.title.rsplit_once(" - ") {
            let headline = headline.trim();
            let publisher = publisher.trim();
            let pub_len = publisher.chars().count();
            if !headline.is_empty()
                && (2..=40).contains(&pub_len)
                && !publisher.contains('-')
            {
                item.source = publisher.to_string();
                item.title = headline.to_string();
            }
        }
    }
    items
}

fn title_dedupe_key(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Merge multiple item lists, sort newest first (`None` timestamps last),
/// deduplicate by normalized lowercase alphanumeric title key, and cap at
/// `limit`.
pub fn merge_news(lists: Vec<Vec<NewsItem>>, limit: usize) -> Vec<NewsItem> {
    let mut all: Vec<NewsItem> = lists.into_iter().flatten().collect();

    all.sort_by(|a, b| match (a.timestamp_utc, b.timestamp_utc) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });

    let mut seen = HashSet::new();
    let mut merged = Vec::with_capacity(all.len().min(limit));
    for item in all {
        if merged.len() >= limit {
            break;
        }
        let key = title_dedupe_key(&item.title);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        merged.push(item);
    }

    merged
}

fn http_agent(timeout_ms: u64) -> ureq::Agent {
    let timeout = Duration::from_millis(timeout_ms.max(500));
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .build()
        .new_agent()
}

fn fetch_xml(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    response
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())
}

fn should_use_fallback(group: NewsGroup, item_count: usize) -> bool {
    group == NewsGroup::All && item_count < 5
}

/// Fetch all primary RSS feeds for `group` with a per-feed timeout, falling
/// back to Google News Business only for [`NewsGroup::All`] when fewer than
/// 5 items are returned from primary feeds.
pub fn fetch_group(group: NewsGroup, timeout_ms: u64) -> NewsSnapshot {
    let agent = http_agent(timeout_ms);
    let mut lists = Vec::new();
    let mut failed_sources = Vec::new();

    for &(source, url) in group.feeds() {
        match fetch_xml(&agent, url) {
            Ok(xml) => lists.push(parse_rss(&xml, source)),
            Err(_) => failed_sources.push(source.to_string()),
        }
    }

    let mut items = merge_news(lists, DEFAULT_NEWS_LIMIT);
    let mut used_fallback = false;

    if should_use_fallback(group, items.len()) {
        match fetch_xml(&agent, GOOGLE_NEWS_FALLBACK_URL) {
            Ok(xml) => {
                items = merge_news(vec![items, parse_google_news(&xml)], DEFAULT_NEWS_LIMIT);
                used_fallback = true;
            }
            Err(_) => failed_sources.push("Google News Business".to_string()),
        }
    }

    NewsSnapshot {
        group,
        items,
        fetched_at_utc: Utc::now().timestamp(),
        used_fallback,
        failed_sources,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_named_decimal_hex_and_preserves_invalid() {
        let input = "AT&amp;T &LT;news&GT; &QUOT;hi&quot; &Apos;ok&apos; a&NBSP;b &lsquo;1&rsquo; &ldquo;2&rdquo; &ndash;&mdash;&hellip; &#65; &#x42; &#X43; &#99999999; &#xZZZZ; &unknown; &amp;lt;";
        let out = unescape_html_entities(input);
        assert_eq!(
            out,
            "AT&T <news> \"hi\" 'ok' a b \u{2018}1\u{2019} \u{201C}2\u{201D} \u{2013}\u{2014}\u{2026} A B C &#99999999; &#xZZZZ; &unknown; &lt;"
        );
    }

    #[test]
    fn parses_rss_plain_cdata_drops_invalid_urls_and_parses_dates() {
        let xml = r#"
        <rss version="2.0"><channel>
          <item>
            <title><![CDATA[Fed holds &amp; signals pause]]></title>
            <link><![CDATA[https://example.com/fed]]></link>
            <pubDate>Wed, 18 Dec 2024 19:00:00 +0000</pubDate>
          </item>
          <item>
            <title>Plain   title
              here</title>
            <link>http://example.com/plain</link>
            <pubDate>not a date</pubDate>
          </item>
          <item>
            <title>Missing scheme</title>
            <link>javascript:alert(1)</link>
          </item>
          <item>
            <title>   </title>
            <link>https://example.com/empty-title</link>
          </item>
          <item>
            <title>Relative URL</title>
            <link>/local/path</link>
          </item>
        </channel></rss>"#;

        let items = parse_rss(xml, "TestWire");
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].title, "Fed holds & signals pause");
        assert_eq!(items[0].url, "https://example.com/fed");
        assert_eq!(items[0].source, "TestWire");
        assert_eq!(items[0].timestamp_utc, Some(1_734_548_400));

        assert_eq!(items[1].title, "Plain title here");
        assert_eq!(items[1].url, "http://example.com/plain");
        assert_eq!(items[1].timestamp_utc, None);
    }

    #[test]
    fn parses_google_news_publisher_suffix() {
        let xml = r#"
        <rss><channel>
          <item>
            <title>Oil climbs on supply data - Reuters</title>
            <link>https://news.google.com/articles/1</link>
            <pubDate>Thu, 19 Dec 2024 10:00:00 GMT</pubDate>
          </item>
          <item>
            <title>US - China trade talks resume - Financial Times</title>
            <link>https://news.google.com/articles/2</link>
          </item>
          <item>
            <title>Headline without suffix</title>
            <link>https://news.google.com/articles/3</link>
          </item>
          <item>
            <title>Too short publisher - X</title>
            <link>https://news.google.com/articles/4</link>
          </item>
          <item>
            <title>Publisher too long - A Very Long Publisher Name Exceeding Forty Chars</title>
            <link>https://news.google.com/articles/5</link>
          </item>
          <item>
            <title>Headline - Co-op News</title>
            <link>https://news.google.com/articles/6</link>
          </item>
        </channel></rss>"#;

        let items = parse_google_news(xml);
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].title, "Oil climbs on supply data");
        assert_eq!(items[0].source, "Reuters");
        assert_eq!(items[1].title, "US - China trade talks resume");
        assert_eq!(items[1].source, "Financial Times");
        assert_eq!(items[2].title, "Headline without suffix");
        assert_eq!(items[2].source, "Google News");
        assert_eq!(items[3].title, "Too short publisher - X");
        assert_eq!(items[3].source, "Google News");
        assert_eq!(
            items[4].title,
            "Publisher too long - A Very Long Publisher Name Exceeding Forty Chars"
        );
        assert_eq!(items[4].source, "Google News");
        assert_eq!(items[5].title, "Headline - Co-op News");
        assert_eq!(items[5].source, "Google News");
    }

    #[test]
    fn fallback_only_triggers_for_all_group_under_five_items() {
        assert!(should_use_fallback(NewsGroup::All, 0));
        assert!(should_use_fallback(NewsGroup::All, 4));
        assert!(!should_use_fallback(NewsGroup::All, 5));
        assert!(!should_use_fallback(NewsGroup::Econ, 0));
        assert!(!should_use_fallback(NewsGroup::Tech, 0));
        assert!(!should_use_fallback(NewsGroup::Crypto, 0));
    }

    #[test]
    fn cnbc_feeds_use_combinedcms_endpoint() {
        let checks = [
            (NewsGroup::All, "100003114"),
            (NewsGroup::Econ, "20910258"),
            (NewsGroup::Tech, "19854910"),
        ];
        for (group, id) in checks {
            let expected = format!(
                "https://search.cnbc.com/rs/search/combinedcms/view.xml?partnerId=wrss01&id={id}"
            );
            assert!(
                group.feeds().iter().any(|(_, url)| *url == expected),
                "missing expected CNBC URL for {group:?}: {expected}"
            );
        }
    }

    #[test]
    fn merges_newest_first_dedupes_normalized_title_and_caps_limit() {
        let make = |title: &str, source: &str, ts: Option<i64>| NewsItem {
            title: title.to_string(),
            url: "https://example.com/a".to_string(),
            source: source.to_string(),
            timestamp_utc: ts,
        };

        let list_a = vec![
            make("Stocks Rally!", "S1", Some(100)),
            make("Undated Item", "S1", None),
            make("Old Story", "S1", Some(50)),
        ];
        let list_b = vec![
            make("stocks, rally.", "S2", Some(200)),
            make("Fresh Break", "S2", Some(300)),
            make("Mid Story", "S2", Some(150)),
        ];

        let merged = merge_news(vec![list_a, list_b], 3);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].title, "Fresh Break");
        assert_eq!(merged[1].title, "stocks, rally.");
        assert_eq!(merged[1].source, "S2");
        assert_eq!(merged[2].title, "Mid Story");

        let with_undated = merge_news(
            vec![
                vec![make("Undated", "S1", None)],
                vec![make("Dated", "S2", Some(1))],
            ],
            10,
        );
        assert_eq!(with_undated[0].title, "Dated");
        assert_eq!(with_undated[1].title, "Undated");
    }

    #[test]
    fn news_cache_respects_ttl_and_clear() {
        let cache = NewsCache::new(Duration::from_secs(60));
        assert!(cache.get(NewsGroup::All).is_none());

        let snap = NewsSnapshot {
            group: NewsGroup::All,
            items: vec![],
            fetched_at_utc: 1_700_000_000,
            used_fallback: false,
            failed_sources: vec![],
        };
        cache.insert(snap.clone());
        assert_eq!(cache.get(NewsGroup::All), Some(snap));

        cache.clear();
        assert!(cache.get(NewsGroup::All).is_none());

        let expired = NewsCache::new(Duration::from_nanos(0));
        expired.insert(NewsSnapshot {
            group: NewsGroup::Tech,
            items: vec![],
            fetched_at_utc: 1_700_000_000,
            used_fallback: false,
            failed_sources: vec![],
        });
        assert!(expired.get(NewsGroup::Tech).is_none());
    }

    #[test]
    fn group_metadata_and_feed_lists_are_populated() {
        assert_eq!(NewsGroup::all().len(), 4);
        for &group in NewsGroup::all() {
            assert!(!group.label().is_empty());
            assert!(group.feeds().len() >= 4);
        }
    }

    #[test]
    fn classifies_headline_impact_high_medium_and_none() {
        // High impact via source and headline keywords.
        assert_eq!(
            classify_headline_impact("Board announces new policy note", "Federal Reserve"),
            Some(EventImpact::High)
        );
        for title in [
            "FOMC holds benchmark rate steady",
            "US CPI rises faster than expected in December",
            "NFP beats forecast as hiring accelerates",
            "Non-farm payrolls add 250,000 jobs",
            "Powell signals patience on next rate cut",
            "ECB decision surprises markets with hawkish tone",
            "BOJ adjusts policy settings overnight",
            "Core PCE inflation print tops estimates",
            "Q4 GDP growth revised higher",
            "Emergency liquidity facility announced",
        ] {
            assert_eq!(
                classify_headline_impact(title, "CNBC Markets"),
                Some(EventImpact::High),
                "expected High for: {title}"
            );
        }

        // Medium impact triggers.
        for title in [
            "Manufacturing PMI rebounds above 50",
            "10-year Treasury yield climbs to 4.5%",
            "ISM services index cools slightly",
            "Fed officials weigh sticky inflation risks",
            "New tariff proposals rattle automakers",
            "Retail sales edge higher ahead of holidays",
            "Gold surges to fresh weekly peak",
        ] {
            assert_eq!(
                classify_headline_impact(title, "WSJ Markets"),
                Some(EventImpact::Medium),
                "expected Medium for: {title}"
            );
        }

        // Routine corporate headlines & word-boundary false positives.
        for title in [
            "Apple launches new laptop color option",
            "Acme Corp beats quarterly software revenue estimates",
            "Capitalism debates dominate tech conference",
            "FedEx updates holiday shipping deadlines",
            "Optimism grows around regional tourism rebound",
        ] {
            assert_eq!(
                classify_headline_impact(title, "MarketWatch"),
                None,
                "expected None for: {title}"
            );
        }

        // Convenience method on NewsItem.
        let item = NewsItem {
            title: "CPI comes in hot".to_string(),
            url: "https://example.com/cpi".to_string(),
            source: "CNBC".to_string(),
            timestamp_utc: None,
        };
        assert_eq!(item.impact(), Some(EventImpact::High));
    }
}
