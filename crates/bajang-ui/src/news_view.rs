//! Minimal Bloomberg-style News Wire, 24h Session Dial & Upcoming Releases (`ECO`) view.
//!
//! Powered by `bajang_data::news_feed`, `bajang_data::sessions`, and
//! `bajang_data::eco_calendar`. Pure dark density strictly using `theme.rs` tokens.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bajang_data::eco_calendar::{
    today_ring_events, upcoming_events, EcoCache, EcoEvent, EcoSnapshot, EventImpact,
};
use bajang_data::news_feed::{NewsCache, NewsGroup, NewsItem, NewsSnapshot};
use bajang_data::sessions::{
    format_now_in_tz, is_eu_uk_dst, is_us_dst, session_status_in_tz, DisplayTz, SessionConfig,
    SessionId,
};
use gpui::prelude::*;
use gpui::{
    canvas, deferred, div, fill, point, px, App, Bounds, Div, FontWeight, MouseButton, PathBuilder,
    Rgba, Size, Window,
};
use serde::{Deserialize, Serialize};

use crate::theme::{
    c, dropdown_ok_footer, status_banner, ACCENT, ACCENT_DARK, BG, BORDER, CARD, DOWN_BG, DOWN_FG,
    MUTED, NEUTRAL_BG, NEUTRAL_FG, ROW_ALT, SCREENED_BG, SCREENED_FG, TEXT, UP_BG, UP_FG, WARN_BG,
    WARN_FG,
};

const DIAL_SIZE: f32 = 224.0;
const ECO_UPCOMING_LIMIT: usize = 20;

/// Muted violet accent for Tokyo session (matches dark theme aesthetic).
const TOKYO_COLOR: Rgba = c(0xa78bfa);
/// Muted slate-olive accent for Lagos session (matches dark theme aesthetic).
const LAGOS_COLOR: Rgba = c(0x94a382);

const fn default_display_tz() -> DisplayTz {
    DisplayTz::Local
}

const fn default_true() -> bool {
    true
}

/// Persisted user preferences for the News Wire & Session Clocks view.
///
/// Older serialized configs that contain `clock_mode` or omit `show_london` /
/// `show_new_york` / `show_tokyo` deserialize cleanly with `London` and
/// `New York` ON by default and extras OFF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsPrefs {
    #[serde(default = "default_display_tz")]
    pub display_tz: DisplayTz,
    #[serde(default = "default_true")]
    pub show_london: bool,
    #[serde(default = "default_true")]
    pub show_new_york: bool,
    #[serde(default)]
    pub show_tokyo: bool,
    #[serde(default)]
    pub show_berlin: bool,
    #[serde(default)]
    pub show_lagos: bool,
}

impl Default for NewsPrefs {
    fn default() -> Self {
        Self {
            display_tz: default_display_tz(),
            show_london: true,
            show_new_york: true,
            show_tokyo: false,
            show_berlin: false,
            show_lagos: false,
        }
    }
}

impl NewsPrefs {
    /// Display order for the `Sessions ▾` multi-select menu and dial rings.
    pub const SESSION_ORDER: [SessionId; 5] = [
        SessionId::London,
        SessionId::NewYork,
        SessionId::Tokyo,
        SessionId::Berlin,
        SessionId::Lagos,
    ];

    pub fn is_session_enabled(&self, id: SessionId) -> bool {
        match id {
            SessionId::London => self.show_london,
            SessionId::NewYork => self.show_new_york,
            SessionId::Tokyo => self.show_tokyo,
            SessionId::Berlin => self.show_berlin,
            SessionId::Lagos => self.show_lagos,
        }
    }

    pub fn toggle_session(&mut self, id: SessionId) {
        match id {
            SessionId::London => self.show_london = !self.show_london,
            SessionId::NewYork => self.show_new_york = !self.show_new_york,
            SessionId::Tokyo => self.show_tokyo = !self.show_tokyo,
            SessionId::Berlin => self.show_berlin = !self.show_berlin,
            SessionId::Lagos => self.show_lagos = !self.show_lagos,
        }
    }

    /// Enabled sessions in canonical display order.
    pub fn enabled_sessions(&self) -> Vec<SessionId> {
        Self::SESSION_ORDER
            .into_iter()
            .filter(|&id| self.is_session_enabled(id))
            .collect()
    }
}

/// Pure session accent color (no separate overlap wedge color).
pub fn session_color(id: SessionId) -> Rgba {
    match id {
        SessionId::London => UP_FG,
        SessionId::NewYork => ACCENT,
        SessionId::Tokyo => TOKYO_COLOR,
        SessionId::Berlin => SCREENED_FG,
        SessionId::Lagos => LAGOS_COLOR,
    }
}

fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// A single non-wrapping arc segment on the 24-hour dial in fractional hours `[0.0, 24.0)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DialArcSegment {
    pub session: SessionId,
    /// Start hour in `DisplayTz`, normalized into `[0.0, 24.0)`.
    pub start_hour: f32,
    /// End hour in `DisplayTz`, in `(start_hour, 24.0]`.
    pub end_hour: f32,
}

/// Parse `"HH:MM"` (or `"HH:MM:SS"`) into fractional hours `[0.0, 24.0)`.
pub fn parse_hhmm_to_hours(hhmm: &str) -> Option<f32> {
    let mut parts = hhmm.split(':');
    let h: f32 = parts.next()?.trim().parse().ok()?;
    let m: f32 = parts.next()?.trim().parse().ok()?;
    if !(0.0..24.0).contains(&h) || !(0.0..60.0).contains(&m) {
        return None;
    }
    Some(h + m / 60.0)
}

/// Split an `[open_hour, close_hour)` interval into 1 or 2 non-wrapping
/// segments inside `[0.0, 24.0]`.
///
/// For example, `22:00–06:00` splits into `[22.0, 24.0]` and `[0.0, 6.0]`.
pub fn split_dial_arc(session: SessionId, open_hour: f32, close_hour: f32) -> Vec<DialArcSegment> {
    let open = open_hour.rem_euclid(24.0);
    let close = close_hour.rem_euclid(24.0);
    if (close - open).abs() < 1e-4 {
        return Vec::new();
    }
    if open < close {
        vec![DialArcSegment {
            session,
            start_hour: open,
            end_hour: close,
        }]
    } else {
        let mut segments = vec![DialArcSegment {
            session,
            start_hour: open,
            end_hour: 24.0,
        }];
        if close > 1e-4 {
            segments.push(DialArcSegment {
                session,
                start_hour: 0.0,
                end_hour: close,
            });
        }
        segments
    }
}

/// Build pure per-session dial arcs rotated into `tz`.
///
/// Only emits segments for the requested `enabled_sessions` — never emits any
/// separate overlap arc or wedge.
pub fn build_dial_arcs(
    enabled_sessions: &[SessionId],
    now_utc: i64,
    tz: DisplayTz,
) -> Vec<DialArcSegment> {
    let cfg = SessionConfig {
        enabled: true,
        custom_open_minutes: None,
        custom_close_minutes: None,
    };
    let mut arcs = Vec::new();
    for &id in enabled_sessions {
        let status = session_status_in_tz(id, &cfg, now_utc, tz);
        if let (Some(open_h), Some(close_h)) = (
            parse_hhmm_to_hours(&status.open_in_display_tz),
            parse_hhmm_to_hours(&status.close_in_display_tz),
        ) {
            arcs.extend(split_dial_arc(id, open_h, close_h));
        }
    }
    arcs
}

/// Brief center readout status line for the 24-hour dial.
pub fn dial_center_status(enabled_sessions: &[SessionId], now_utc: i64) -> String {
    let cfg = SessionConfig {
        enabled: true,
        custom_open_minutes: None,
        custom_close_minutes: None,
    };
    let open: Vec<SessionId> = enabled_sessions
        .iter()
        .copied()
        .filter(|&id| session_status_in_tz(id, &cfg, now_utc, DisplayTz::Utc).is_open)
        .collect();
    let ldn_open = open.contains(&SessionId::London);
    let ny_open = open.contains(&SessionId::NewYork);
    if ldn_open && ny_open {
        "LDN & NY".to_string()
    } else if ldn_open {
        "LDN OPEN".to_string()
    } else if ny_open {
        "NY OPEN".to_string()
    } else if let Some(first) = open.first() {
        format!("{} OPEN", first.short_code())
    } else {
        "CLOSED".to_string()
    }
}

/// Format relative countdown for an economic release timestamp.
///
/// Examples: `"in 1h 09m"`, `"in 12m"`, `"now"`, `"3m ago"`.
pub fn format_eco_relative(event_ts_utc: i64, now_utc: i64) -> String {
    let diff = event_ts_utc - now_utc;
    if diff.abs() < 60 {
        return "now".to_string();
    }
    if diff > 0 {
        let mins = diff / 60;
        if mins >= 1_440 {
            let days = mins / 1_440;
            let rem_hours = (mins % 1_440) / 60;
            format!("in {days}d {rem_hours}h")
        } else if mins >= 60 {
            format!("in {}h {:02}m", mins / 60, mins % 60)
        } else {
            format!("in {mins}m")
        }
    } else {
        let mins = (-diff) / 60;
        if mins >= 60 {
            format!("{}h {:02}m ago", mins / 60, mins % 60)
        } else {
            format!("{mins}m ago")
        }
    }
}

/// Runtime state for the News Wire, 24h Session Dial & `ECO` view.
pub struct NewsViewState {
    pub prefs: NewsPrefs,
    pub active_group: NewsGroup,
    pub search_query: String,
    pub search_focused: bool,
    pub tz_dropdown_open: bool,
    pub sessions_dropdown_open: bool,
    pub cache: Arc<NewsCache>,
    pub snapshot: Option<NewsSnapshot>,
    pub loading: bool,
    pub error_message: Option<String>,
    pub fetch_gen: u64,
    pub eco_cache: Arc<EcoCache>,
    pub eco_snapshot: Option<EcoSnapshot>,
    pub eco_loading: bool,
    pub eco_error: Option<String>,
    pub now_utc: i64,
    pub ticker_running: bool,
}

impl NewsViewState {
    pub fn new(prefs: NewsPrefs) -> Self {
        Self {
            prefs,
            active_group: NewsGroup::All,
            search_query: String::new(),
            search_focused: false,
            tz_dropdown_open: false,
            sessions_dropdown_open: false,
            cache: Arc::new(NewsCache::default()),
            snapshot: None,
            loading: false,
            error_message: None,
            fetch_gen: 0,
            eco_cache: Arc::new(EcoCache::default()),
            eco_snapshot: None,
            eco_loading: false,
            eco_error: None,
            now_utc: unix_now_utc(),
            ticker_running: false,
        }
    }

    /// Switch the active news group, invalidating any in-flight fetch generation
    /// and clearing `loading` so the new group can fetch immediately.
    pub fn select_group(&mut self, group: NewsGroup) {
        self.active_group = group;
        self.tz_dropdown_open = false;
        self.sessions_dropdown_open = false;
        self.fetch_gen = self.fetch_gen.wrapping_add(1);
        self.loading = false;
    }

    /// Apply the result of a background fetch if its generation is still current.
    pub fn apply_snapshot(&mut self, gen: u64, snapshot: NewsSnapshot) {
        if gen != self.fetch_gen || snapshot.group != self.active_group {
            return;
        }
        self.loading = false;
        self.now_utc = unix_now_utc();
        if snapshot.items.is_empty() && !snapshot.failed_sources.is_empty() {
            self.error_message = Some(
                "Unable to load news feeds (offline or unreachable). Click Refresh to retry."
                    .to_string(),
            );
        } else {
            self.error_message = None;
        }
        self.snapshot = Some(snapshot);
    }

    /// Apply the result of a background economic calendar fetch.
    pub fn apply_eco_result(&mut self, result: Result<EcoSnapshot, String>) {
        self.eco_loading = false;
        match result {
            Ok(snap) => {
                self.eco_error = None;
                self.eco_snapshot = Some(snap);
            }
            Err(err) => {
                self.eco_error = Some(err);
            }
        }
    }

    /// Append a typed character to the search filter query.
    pub fn push_search_char(&mut self, ch: char) {
        if self.search_query.chars().count() < 80 {
            self.search_query.push(ch);
        }
    }

    /// Remove the last character from the search filter query.
    pub fn pop_search_char(&mut self) -> bool {
        self.search_query.pop().is_some()
    }
}

pub fn unix_now_utc() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Filter news items case-insensitively by substring match across headline title and source.
pub fn filter_items<'a>(items: &'a [NewsItem], query: &str) -> Vec<&'a NewsItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return items.iter().collect();
    }
    let needle = trimmed.to_lowercase();
    items
        .iter()
        .filter(|item| {
            item.title.to_lowercase().contains(&needle)
                || item.source.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Format relative elapsed time since the last fetch (e.g. `"Updated just now"`, `"Updated 3m ago"`).
pub fn format_updated_ago(fetched_at_utc: i64, now_utc: i64) -> String {
    let diff = (now_utc - fetched_at_utc).max(0);
    if diff < 60 {
        "Updated just now".to_string()
    } else if diff < 3_600 {
        format!("Updated {}m ago", diff / 60)
    } else {
        format!("Updated {}h ago", diff / 3_600)
    }
}

fn known_tz_offset_secs(tz: DisplayTz, utc_ts: i64) -> Option<i64> {
    match tz {
        DisplayTz::Local => None,
        DisplayTz::Utc => Some(0),
        DisplayTz::NewYork => Some(if is_us_dst(utc_ts) { -4 } else { -5 } * 3_600),
        DisplayTz::London => Some(if is_eu_uk_dst(utc_ts) { 1 } else { 0 } * 3_600),
        DisplayTz::Lagos => Some(3_600),
        DisplayTz::Berlin => Some(if is_eu_uk_dst(utc_ts) { 2 } else { 1 } * 3_600),
        DisplayTz::Tokyo => Some(9 * 3_600),
    }
}

/// Days-to-civil-date (Howard Hinnant's algorithm). Returns `(year, month, day)`.
fn civil_date_from_unix(unix_secs: i64) -> (i64, u32, u32) {
    let days = unix_secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe as i64 + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn month_short(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "—",
    }
}

fn is_same_day_in_tz(ts: i64, now_utc: i64, tz: DisplayTz) -> bool {
    match (
        known_tz_offset_secs(tz, ts),
        known_tz_offset_secs(tz, now_utc),
    ) {
        (Some(ts_off), Some(now_off)) => {
            (ts + ts_off).div_euclid(86_400) == (now_utc + now_off).div_euclid(86_400)
        }
        _ => {
            let delta = (now_utc - ts).abs();
            if delta < 86_400 {
                let ts_hhmm = format_now_in_tz(ts, tz);
                let now_hhmm = format_now_in_tz(now_utc, tz);
                if ts <= now_utc {
                    ts_hhmm <= now_hhmm
                } else {
                    ts_hhmm >= now_hhmm
                }
            } else {
                false
            }
        }
    }
}

/// Format a news item timestamp in `tz`: `"HH:MM"` when on the same day as
/// `now_utc`, or `"Dec 29"` for older dates. Missing timestamps return `"—"`.
pub fn format_row_timestamp(timestamp_utc: Option<i64>, now_utc: i64, tz: DisplayTz) -> String {
    let Some(ts) = timestamp_utc else {
        return "—".to_string();
    };
    if is_same_day_in_tz(ts, now_utc, tz) {
        let full = format_now_in_tz(ts, tz);
        full.get(..5).unwrap_or(&full).to_string()
    } else {
        let offset = known_tz_offset_secs(tz, ts).unwrap_or(0);
        let (_, month, day) = civil_date_from_unix(ts + offset);
        format!("{} {:02}", month_short(month), day)
    }
}

/// Format an economic calendar event timestamp in `tz`: `"HH:MM"` when on the
/// same day as `now_utc`, or `"Dec 31 14:30"` otherwise.
pub fn format_eco_timestamp(timestamp_utc: Option<i64>, now_utc: i64, tz: DisplayTz) -> String {
    let Some(ts) = timestamp_utc else {
        return "—".to_string();
    };
    let full = format_now_in_tz(ts, tz);
    let hhmm = full.get(..5).unwrap_or(&full);
    if is_same_day_in_tz(ts, now_utc, tz) {
        hhmm.to_string()
    } else {
        let offset = known_tz_offset_secs(tz, ts).unwrap_or(0);
        let (_, month, day) = civil_date_from_unix(ts + offset);
        format!("{} {:02} {hhmm}", month_short(month), day)
    }
}

fn source_badge_colors(source: &str) -> (Rgba, Rgba) {
    let lower = source.to_ascii_lowercase();
    if lower.contains("bloomberg") {
        (SCREENED_BG, SCREENED_FG)
    } else if lower.contains("wsj") || lower.contains("wall street") {
        (WARN_BG, WARN_FG)
    } else if lower.contains("financial times") || lower.starts_with("ft") {
        (DOWN_BG, DOWN_FG)
    } else if lower.contains("fed") {
        (UP_BG, UP_FG)
    } else if lower.contains("coindesk")
        || lower.contains("cointelegraph")
        || lower.contains("decrypt")
    {
        (WARN_BG, WARN_FG)
    } else {
        (NEUTRAL_BG, NEUTRAL_FG)
    }
}

fn session_menu_label(id: SessionId) -> &'static str {
    match id {
        SessionId::London => "London",
        SessionId::NewYork => "New York",
        SessionId::Tokyo => "Tokyo",
        SessionId::Berlin => "Berlin (Xetra)",
        SessionId::Lagos => "Lagos (NGX)",
    }
}

fn group_pill_label(group: NewsGroup) -> &'static str {
    match group {
        NewsGroup::All => "ALL",
        NewsGroup::Econ => "ECON",
        NewsGroup::Tech => "TECH",
        NewsGroup::Crypto => "CRYPTO",
    }
}

/// Callback bundle emitted by `render_news_view` to mutate `BajangApp`.
pub enum NewsAction {
    ToggleSessionsDropdown,
    CloseSessionsDropdown,
    ToggleSession(SessionId),
    ToggleTzDropdown,
    SelectDisplayTz(DisplayTz),
    SelectGroup(NewsGroup),
    Refresh,
    FocusSearch,
    ClearSearch,
    OpenUrl(String),
}

pub fn render_news_view(
    state: &NewsViewState,
    on_action: impl Fn(NewsAction, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let clocks_card = render_clocks_card(state, on_action.clone());
    let news_wire = render_news_wire(state, on_action);
    let eco_panel = render_eco_panel(state);

    let bottom_area = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_row()
        .gap_3()
        .overflow_hidden()
        .child(news_wire)
        .child(eco_panel);

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .gap_3()
        .overflow_hidden()
        .child(clocks_card)
        .child(bottom_area)
}

fn render_clocks_card(
    state: &NewsViewState,
    on_action: impl Fn(NewsAction, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let now_utc = state.now_utc;
    let prefs = state.prefs;
    let tz = prefs.display_tz;
    let tz_code = tz.short_code();
    let enabled = prefs.enabled_sessions();

    // Left: 24-hour Session Dial + Legend
    let dial_column = render_session_dial(state, &enabled);

    // Right header: SESSIONS | NOW HH:MM:SS <TZ> | Sessions (N) ▾ | TZ: <short> ▾
    let now_hhmmss = format_now_in_tz(now_utc, tz);
    let header_left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(MUTED)
                .child("SESSIONS"),
        )
        .child(
            div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(ROW_ALT)
                .border_1()
                .border_color(BORDER)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .whitespace_nowrap()
                .child(format!("NOW {now_hhmmss} {tz_code}")),
        );

    // Sessions (N) ▾ opaque deferred multi-select dropdown
    let on_sessions_toggle = on_action.clone();
    let sessions_menu = state.sessions_dropdown_open.then(|| {
        let mut menu = div()
            .id("news-sessions-menu")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .top(px(28.))
            .right_0()
            .min_w(px(176.))
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .shadow_md();
        for &id in &NewsPrefs::SESSION_ORDER {
            let checked = prefs.is_session_enabled(id);
            let dot_color = session_color(id);
            let on_pick = on_action.clone();
            menu = menu.child(
                div()
                    .id(format!("news-session-opt-{}", id.short_code()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .bg(CARD)
                    .hover(|s| s.bg(ROW_ALT))
                    .on_click(move |_, w, cx| on_pick(NewsAction::ToggleSession(id), w, cx))
                    .child(
                        div()
                            .w(px(14.))
                            .h(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .bg(if checked { ACCENT } else { ROW_ALT })
                            .border_1()
                            .border_color(if checked { ACCENT } else { BORDER })
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(ACCENT_DARK)
                            .child(if checked { "✓" } else { "" }),
                    )
                    .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(dot_color))
                    .child(
                        div()
                            .text_color(if checked { TEXT } else { MUTED })
                            .font_weight(if checked {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .child(session_menu_label(id)),
                    ),
            );
        }
        let on_ok = on_action.clone();
        menu.child(dropdown_ok_footer("news-sessions-ok", move |_, w, cx| {
            on_ok(NewsAction::CloseSessionsDropdown, w, cx)
        }))
    });

    let sessions_dropdown = div()
        .relative()
        .child(
            div()
                .id("news-sessions-dropdown")
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(ROW_ALT)
                .border_1()
                .border_color(if state.sessions_dropdown_open {
                    ACCENT
                } else {
                    BORDER
                })
                .text_color(TEXT)
                .hover(|s| s.border_color(ACCENT))
                .child(format!("Sessions ({}) ▾", enabled.len()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| {
                    on_sessions_toggle(NewsAction::ToggleSessionsDropdown, w, cx)
                }),
        )
        .when_some(sessions_menu, |el, menu| {
            el.child(deferred(menu).with_priority(3))
        });

    // TZ: <short> ▾ opaque deferred dropdown
    let on_tz_toggle = on_action.clone();
    let tz_menu = state.tz_dropdown_open.then(|| {
        let mut menu = div()
            .id("news-tz-menu")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .top(px(28.))
            .right_0()
            .min_w(px(124.))
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .rounded_md()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .shadow_md();
        for &opt_tz in DisplayTz::all() {
            let selected = opt_tz == tz;
            let on_pick = on_action.clone();
            menu = menu.child(
                div()
                    .id(format!("news-tz-opt-{}", opt_tz.short_code()))
                    .px_2p5()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(if selected {
                        FontWeight::BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if selected { ACCENT } else { CARD })
                    .text_color(if selected { ACCENT_DARK } else { TEXT })
                    .hover(|s| if selected { s } else { s.bg(ROW_ALT) })
                    .child(opt_tz.label())
                    .on_click(move |_, w, cx| on_pick(NewsAction::SelectDisplayTz(opt_tz), w, cx)),
            );
        }
        menu
    });

    let tz_dropdown = div()
        .relative()
        .child(
            div()
                .id("news-tz-dropdown")
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(ROW_ALT)
                .border_1()
                .border_color(if state.tz_dropdown_open {
                    ACCENT
                } else {
                    BORDER
                })
                .text_color(TEXT)
                .hover(|s| s.border_color(ACCENT))
                .child(format!("TZ: {tz_code} ▾"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| on_tz_toggle(NewsAction::ToggleTzDropdown, w, cx)),
        )
        .when_some(tz_menu, |el, menu| el.child(deferred(menu).with_priority(2)));

    let header_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(header_left)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(sessions_dropdown)
                .child(tz_dropdown),
        );

    // Prominent cards for London & New York (when enabled)
    let primary_ids: Vec<SessionId> = [SessionId::London, SessionId::NewYork]
        .into_iter()
        .filter(|id| prefs.is_session_enabled(*id))
        .collect();
    let extra_ids: Vec<SessionId> = [SessionId::Tokyo, SessionId::Berlin, SessionId::Lagos]
        .into_iter()
        .filter(|id| prefs.is_session_enabled(*id))
        .collect();

    let cfg = SessionConfig {
        enabled: true,
        custom_open_minutes: None,
        custom_close_minutes: None,
    };

    let primary_row = (!primary_ids.is_empty()).then(|| {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_3()
            .children(primary_ids.into_iter().map(|id| {
                let status = session_status_in_tz(id, &cfg, now_utc, tz);
                let dot_color = session_color(id);
                let prefix = if status.is_open {
                    "Closes in "
                } else {
                    "Opens in "
                };
                div()
                    .flex_1()
                    .min_w(px(210.))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .px_3p5()
                    .py_3()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(if status.is_open {
                        with_alpha(dot_color, 0.55)
                    } else {
                        BORDER
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(dot_color))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(TEXT)
                                            .child(id.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(if status.is_open { UP_BG } else { NEUTRAL_BG })
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if status.is_open { UP_FG } else { MUTED })
                                    .child(if status.is_open { "OPEN" } else { "CLOSED" }),
                            ),
                    )
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if status.is_open { dot_color } else { TEXT })
                            .whitespace_nowrap()
                            .child(format!("{prefix}{}", status.formatted_countdown)),
                    )
                    .child(div().text_xs().text_color(MUTED).child(format!(
                        "{}–{} {tz_code}",
                        status.open_in_display_tz, status.close_in_display_tz
                    )))
            }))
    });

    // Compact single-line chips for extras (Tokyo, Berlin, Lagos)
    let extras_col = (!extra_ids.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .children(extra_ids.into_iter().map(|id| {
                let status = session_status_in_tz(id, &cfg, now_utc, tz);
                let dot_color = session_color(id);
                let prefix = if status.is_open {
                    "Closes in "
                } else {
                    "Opens in "
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .bg(ROW_ALT)
                    .border_1()
                    .border_color(if status.is_open {
                        with_alpha(dot_color, 0.45)
                    } else {
                        BORDER
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(TEXT)
                                    .child(session_menu_label(id)),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(if status.is_open { UP_BG } else { NEUTRAL_BG })
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if status.is_open { UP_FG } else { MUTED })
                                    .child(if status.is_open { "OPEN" } else { "CLOSED" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if status.is_open { dot_color } else { TEXT })
                                    .child(format!("{prefix}{}", status.formatted_countdown)),
                            )
                            .child(div().text_xs().text_color(MUTED).child(format!(
                                "{}–{} {tz_code}",
                                status.open_in_display_tz, status.close_in_display_tz
                            ))),
                    )
            }))
    });

    let empty_hint = enabled.is_empty().then(|| {
        div()
            .px_3()
            .py_4()
            .rounded_md()
            .bg(ROW_ALT)
            .border_1()
            .border_color(BORDER)
            .text_sm()
            .text_color(MUTED)
            .child("No sessions selected. Use Sessions ▾ to enable markets.")
    });

    let right_column = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .justify_between()
        .gap_3()
        .child(header_row)
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap_2p5()
                .when_some(primary_row, |el, row| el.child(row))
                .when_some(extras_col, |el, col| el.child(col))
                .when_some(empty_hint, |el, hint| el.child(hint)),
        );

    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_5()
        .px_4()
        .py_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(dial_column)
        .child(right_column)
}

fn render_session_dial(state: &NewsViewState, enabled: &[SessionId]) -> Div {
    let now_utc = state.now_utc;
    let tz = state.prefs.display_tz;
    let tz_code = tz.short_code();
    let now_hhmmss = format_now_in_tz(now_utc, tz);
    let now_hhmm = now_hhmmss.get(..5).unwrap_or(&now_hhmmss).to_string();
    let now_hour = parse_hhmm_to_hours(&now_hhmmss).unwrap_or(0.0);
    let center_status = dial_center_status(enabled, now_utc);

    let arcs = build_dial_arcs(enabled, now_utc, tz);
    let cfg = SessionConfig {
        enabled: true,
        custom_open_minutes: None,
        custom_close_minutes: None,
    };
    let open_map: Vec<(SessionId, bool)> = enabled
        .iter()
        .map(|&id| {
            let is_open = session_status_in_tz(id, &cfg, now_utc, tz).is_open;
            (id, is_open)
        })
        .collect();
    let enabled_vec = enabled.to_vec();

    // Collect High/Med ring events for today in DisplayTz.
    let ring_dots: Vec<(f32, EventImpact)> = state
        .eco_snapshot
        .as_ref()
        .map(|snap| {
            today_ring_events(&snap.events, now_utc, tz)
                .into_iter()
                .filter_map(|e| {
                    let ts = e.timestamp_utc?;
                    let hhmmss = format_now_in_tz(ts, tz);
                    let hour = parse_hhmm_to_hours(&hhmmss)?;
                    Some((hour, e.impact))
                })
                .collect()
        })
        .unwrap_or_default();

    let dial_canvas = canvas(
        |bounds, _w, _cx| bounds,
        move |bounds, _, window, _cx| {
            paint_session_dial(bounds, &enabled_vec, &open_map, &arcs, now_hour, &ring_dots, window);
        },
    )
    .size_full();

    // Center readout overlay inside the clear center hole of the dial.
    let center_readout = div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(TEXT)
                .child(now_hhmm),
        )
        .child(
            div()
                .text_size(px(9.5))
                .font_weight(FontWeight::BOLD)
                .text_color(if center_status == "CLOSED" {
                    MUTED
                } else {
                    UP_FG
                })
                .child(center_status),
        )
        .child(
            div()
                .text_size(px(9.5))
                .text_color(MUTED)
                .child(tz_code),
        );

    let dial_frame = div()
        .relative()
        .w(px(DIAL_SIZE))
        .h(px(DIAL_SIZE))
        .flex_shrink_0()
        .child(dial_canvas)
        // Cardinal 24h labels (crisp GPUI text outside the ring)
        .child(
            div()
                .absolute()
                .top(px(0.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .child("00"),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .child("12"),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(0.))
                .flex()
                .items_center()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .child("06"),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(0.))
                .flex()
                .items_center()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED)
                .child("18"),
        )
        .child(center_readout);

    // Minimal legend directly beneath the dial (NO Overlap item!)
    let mut legend = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap_x_3()
        .gap_y_1()
        .max_w(px(DIAL_SIZE + 28.));
    for &id in enabled {
        legend = legend.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(session_color(id)))
                .child(div().text_size(px(10.)).text_color(MUTED).child(id.short_code())),
        );
    }
    legend = legend.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(DOWN_FG))
            .child(div().text_size(px(10.)).text_color(MUTED).child("High News")),
    );

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .child(dial_frame)
        .child(legend)
}

fn hour_to_angle(hour: f32) -> f32 {
    (hour / 24.0) * TAU - FRAC_PI_2
}

fn paint_circle_ring(
    window: &mut Window,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_width: f32,
    color: Rgba,
) {
    let steps = 72usize;
    let mut builder = PathBuilder::stroke(px(stroke_width));
    for i in 0..=steps {
        let angle = (i as f32 / steps as f32) * TAU;
        let pt = point(px(cx + radius * angle.cos()), px(cy + radius * angle.sin()));
        if i == 0 {
            builder.move_to(pt);
        } else {
            builder.line_to(pt);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_arc(
    window: &mut Window,
    cx: f32,
    cy: f32,
    radius: f32,
    seg: DialArcSegment,
    stroke_width: f32,
    color: Rgba,
) {
    let span = (seg.end_hour - seg.start_hour).max(0.0);
    if span <= 1e-4 {
        return;
    }
    let steps = ((span * 4.0).ceil() as usize).max(2);
    let mut builder = PathBuilder::stroke(px(stroke_width));
    for i in 0..=steps {
        let h = seg.start_hour + span * (i as f32 / steps as f32);
        let angle = hour_to_angle(h);
        let pt = point(px(cx + radius * angle.cos()), px(cy + radius * angle.sin()));
        if i == 0 {
            builder.move_to(pt);
        } else {
            builder.line_to(pt);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_dot(window: &mut Window, cx: f32, cy: f32, radius: f32, color: Rgba) {
    window.paint_quad(
        fill(
            Bounds::new(
                point(px(cx - radius), px(cy - radius)),
                Size::new(px(radius * 2.0), px(radius * 2.0)),
            ),
            color,
        )
        .corner_radii(px(radius)),
    );
}

fn paint_session_dial(
    bounds: Bounds<gpui::Pixels>,
    enabled: &[SessionId],
    open_map: &[(SessionId, bool)],
    arcs: &[DialArcSegment],
    now_hour: f32,
    ring_dots: &[(f32, EventImpact)],
    window: &mut Window,
) {
    let bx: f32 = bounds.origin.x.into();
    let by: f32 = bounds.origin.y.into();
    let bw: f32 = bounds.size.width.into();
    let bh: f32 = bounds.size.height.into();
    let cx = bx + bw * 0.5;
    let cy = by + bh * 0.5;
    let rim_radius = bw.min(bh) * 0.5 - 20.0; // ~92px on 224px dial

    // Outer dark bezel ring
    paint_circle_ring(window, cx, cy, rim_radius, 1.5, BORDER);

    // 24 subtle hour ticks
    for hour in 0..24 {
        let angle = hour_to_angle(hour as f32);
        let major = hour % 6 == 0;
        let inner = rim_radius - if major { 6.0 } else { 3.5 };
        let outer = rim_radius;
        let mut builder = PathBuilder::stroke(px(if major { 1.5 } else { 1.0 }));
        builder.move_to(point(px(cx + inner * angle.cos()), px(cy + inner * angle.sin())));
        builder.line_to(point(px(cx + outer * angle.cos()), px(cy + outer * angle.sin())));
        if let Ok(path) = builder.build() {
            window.paint_path(path, if major { MUTED } else { with_alpha(BORDER, 0.9) });
        }
    }

    // Concentric pure session rings (NO overlap wedge!)
    let count = enabled.len();
    let stroke_w = if count <= 2 { 6.5 } else { 5.0 };
    let ring_step = if count <= 2 { 10.5 } else { 7.8 };
    let outer_track = rim_radius - 11.0;

    for (idx, &id) in enabled.iter().enumerate() {
        let radius = outer_track - (idx as f32) * ring_step;
        if radius < 36.0 {
            continue;
        }
        // Subtle background track for this session's ring
        paint_circle_ring(window, cx, cy, radius, stroke_w, with_alpha(ROW_ALT, 0.95));
        let is_open = open_map
            .iter()
            .find(|(sid, _)| *sid == id)
            .is_some_and(|(_, open)| *open);
        let color = if is_open {
            session_color(id)
        } else {
            with_alpha(session_color(id), 0.45)
        };
        for &seg in arcs.iter().filter(|s| s.session == id) {
            paint_arc(window, cx, cy, radius, seg, stroke_w, color);
        }
    }

    // Live NOW hand behind center disk, out to outer rim + dot
    let now_angle = hour_to_angle(now_hour);
    let mut hand = PathBuilder::stroke(px(1.5));
    hand.move_to(point(px(cx), px(cy)));
    hand.line_to(point(
        px(cx + rim_radius * now_angle.cos()),
        px(cy + rim_radius * now_angle.sin()),
    ));
    if let Ok(path) = hand.build() {
        window.paint_path(path, with_alpha(TEXT, 0.85));
    }

    // Solid center disk so the NOW hand never cuts across the HH:MM readout
    let center_disk_r = 35.0;
    paint_dot(window, cx, cy, center_disk_r, CARD);
    paint_circle_ring(window, cx, cy, center_disk_r, 1.0, with_alpha(BORDER, 0.6));

    // Bright NOW tip dot on the rim
    let dot_x = cx + rim_radius * now_angle.cos();
    let dot_y = cy + rim_radius * now_angle.sin();
    paint_dot(window, dot_x, dot_y, 4.5, BG);
    paint_dot(window, dot_x, dot_y, 3.0, TEXT);

    // High/Medium economic event dots along the outer rim
    let event_r = rim_radius + 3.0;
    for &(hour, impact) in ring_dots {
        let angle = hour_to_angle(hour);
        let ex = cx + event_r * angle.cos();
        let ey = cy + event_r * angle.sin();
        let dot_color = match impact {
            EventImpact::High => DOWN_FG,
            EventImpact::Medium => WARN_FG,
            EventImpact::Low => MUTED,
        };
        paint_dot(window, ex, ey, 4.2, BG);
        paint_dot(window, ex, ey, 3.0, dot_color);
    }
}

fn render_news_wire(
    state: &NewsViewState,
    on_action: impl Fn(NewsAction, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    // Group pills: ALL · ECON · TECH · CRYPTO
    let mut group_pills = div().flex().flex_row().items_center().gap_1();
    for &group in NewsGroup::all() {
        let active = group == state.active_group;
        let on_group = on_action.clone();
        group_pills = group_pills.child(
            div()
                .id(format!("news-group-{}", group.label()))
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .bg(if active { ACCENT } else { ROW_ALT })
                .border_1()
                .border_color(if active { ACCENT } else { BORDER })
                .text_color(if active { ACCENT_DARK } else { MUTED })
                .hover(|s| if active { s } else { s.border_color(ACCENT) })
                .child(group_pill_label(group))
                .on_click(move |_, w, cx| on_group(NewsAction::SelectGroup(group), w, cx)),
        );
    }

    // Lightweight search input box
    let on_focus = on_action.clone();
    let on_clear = on_action.clone();
    let has_query = !state.search_query.is_empty();
    let search_text = if has_query {
        state.search_query.clone()
    } else if state.search_focused {
        "|".to_string()
    } else {
        "Filter headlines or source…".to_string()
    };
    let search_box = div()
        .id("news-search-input")
        .w(px(210.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_1()
        .px_2p5()
        .py_1()
        .rounded_md()
        .bg(BG)
        .border_1()
        .border_color(if state.search_focused { ACCENT } else { BORDER })
        .cursor_text()
        .on_click(move |_, w, cx| on_focus(NewsAction::FocusSearch, w, cx))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .text_color(if has_query { TEXT } else { MUTED })
                .child(if has_query && state.search_focused {
                    format!("{search_text}|")
                } else {
                    search_text
                }),
        )
        .when(has_query, |el| {
            el.child(
                div()
                    .id("news-search-clear")
                    .px_1()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(MUTED)
                    .hover(|s| s.text_color(TEXT))
                    .child("×")
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        on_clear(NewsAction::ClearSearch, w, cx);
                    }),
            )
        });

    // Status badge + Refresh button
    let status_badge = if state.loading {
        div().text_xs().text_color(MUTED).child("Loading…")
    } else if let Some(snap) = state.snapshot.as_ref() {
        if snap.used_fallback {
            div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(WARN_BG)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(WARN_FG)
                .child("Fallback: Google News")
        } else if snap.items.is_empty() && !snap.failed_sources.is_empty() {
            div()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .bg(DOWN_BG)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(DOWN_FG)
                .child("Offline")
        } else {
            div()
                .text_xs()
                .text_color(MUTED)
                .child(format_updated_ago(snap.fetched_at_utc, state.now_utc))
        }
    } else {
        div().text_xs().text_color(MUTED).child("Ready")
    };

    let on_refresh = on_action.clone();
    let refresh_btn = div()
        .id("news-refresh-btn")
        .px_2p5()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .text_color(TEXT)
        .hover(|s| s.border_color(ACCENT))
        .child(if state.loading {
            "Refreshing…"
        } else {
            "Refresh"
        })
        .on_click(move |_, w, cx| on_refresh(NewsAction::Refresh, w, cx));

    let toolbar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(group_pills)
                .child(search_box),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(status_badge)
                .child(refresh_btn),
        );

    // Table header: TIME · SOURCE · IMPACT · HEADLINE
    let table_header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .px_3()
        .py_1p5()
        .bg(ROW_ALT)
        .border_b_1()
        .border_color(BORDER)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(MUTED)
        .child(div().w(px(56.)).flex_shrink_0().child("TIME"))
        .child(div().w(px(126.)).flex_shrink_0().child("SOURCE"))
        .child(div().w(px(48.)).flex_shrink_0().child("IMPACT"))
        .child(div().flex_1().child("HEADLINE"));

    // Scrollable headline rows
    let items: &[NewsItem] = state
        .snapshot
        .as_ref()
        .map(|s| s.items.as_slice())
        .unwrap_or(&[]);
    let filtered = filter_items(items, &state.search_query);

    let mut scroll = div()
        .id("news-wire-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col();

    if state.loading && items.is_empty() {
        scroll = scroll.child(
            div()
                .px_4()
                .py_6()
                .text_sm()
                .text_color(MUTED)
                .child("Fetching latest headlines…"),
        );
    } else if filtered.is_empty() {
        let empty_msg = if !state.search_query.trim().is_empty() && !items.is_empty() {
            format!("No headlines match \"{}\".", state.search_query.trim())
        } else if state.error_message.is_some() {
            "No cached headlines available.".to_string()
        } else {
            "No headlines loaded yet. Click Refresh to fetch.".to_string()
        };
        scroll = scroll.child(div().px_4().py_6().text_sm().text_color(MUTED).child(empty_msg));
    } else {
        for (idx, item) in filtered.iter().enumerate() {
            let impact = item.impact();
            let base_bg = if idx % 2 == 0 { CARD } else { ROW_ALT };
            let (row_bg, left_bar) = match impact {
                Some(EventImpact::High) => (with_alpha(DOWN_BG, 0.45), DOWN_FG),
                Some(EventImpact::Medium) => (with_alpha(WARN_BG, 0.40), WARN_FG),
                Some(EventImpact::Low) | None => (base_bg, with_alpha(BORDER, 0.0)),
            };
            let (badge_bg, badge_fg) = source_badge_colors(&item.source);
            let ts_label =
                format_row_timestamp(item.timestamp_utc, state.now_utc, state.prefs.display_tz);
            let url = item.url.clone();
            let on_open = on_action.clone();

            let impact_cell = match impact {
                Some(EventImpact::High) => div().w(px(48.)).flex_shrink_0().child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(DOWN_BG)
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(DOWN_FG)
                        .child("HIGH"),
                ),
                Some(EventImpact::Medium) => div().w(px(48.)).flex_shrink_0().child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(WARN_BG)
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(WARN_FG)
                        .child("MED"),
                ),
                Some(EventImpact::Low) | None => div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(MUTED)
                    .child("—"),
            };

            scroll = scroll.child(
                div()
                    .id(("news-row", idx))
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .bg(row_bg)
                    .border_b_1()
                    .border_color(BORDER)
                    .cursor_pointer()
                    .hover(|s| s.bg(BG))
                    .on_click(move |_, w, cx| on_open(NewsAction::OpenUrl(url.clone()), w, cx))
                    .child(div().w(px(3.)).flex_shrink_0().bg(left_bar))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .pl_2()
                            .pr_3()
                            .py_1p5()
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(MUTED)
                                    .whitespace_nowrap()
                                    .child(ts_label),
                            )
                            .child(
                                div().w(px(126.)).flex_shrink_0().child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(badge_bg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(badge_fg)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(item.source.clone()),
                                ),
                            )
                            .child(impact_cell)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .text_color(TEXT)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(item.title.clone()),
                            ),
                    ),
            );
        }
    }

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(toolbar)
        .when_some(state.error_message.clone(), |el, msg| {
            el.child(div().px_3().pt_2().child(status_banner(DOWN_BG, DOWN_FG, msg)))
        })
        .child(table_header)
        .child(scroll)
}

fn render_eco_panel(state: &NewsViewState) -> Div {
    let tz = state.prefs.display_tz;
    let tz_code = tz.short_code();
    let now_utc = state.now_utc;

    let all_events: &[EcoEvent] = state
        .eco_snapshot
        .as_ref()
        .map(|s| s.events.as_slice())
        .unwrap_or(&[]);
    let upcoming = upcoming_events(all_events, now_utc, ECO_UPCOMING_LIMIT);
    let high_count = upcoming
        .iter()
        .filter(|e| e.impact == EventImpact::High)
        .count();

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(BORDER)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(MUTED)
                .whitespace_nowrap()
                .child(format!("UPCOMING RELEASES ({tz_code})")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(if high_count > 0 { DOWN_BG } else { NEUTRAL_BG })
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .rounded_full()
                        .bg(if high_count > 0 { DOWN_FG } else { MUTED }),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if high_count > 0 { DOWN_FG } else { MUTED })
                        .child(format!("{high_count} HIGH")),
                ),
        );

    let mut scroll = div()
        .id("news-eco-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col();

    if state.eco_loading && all_events.is_empty() {
        scroll = scroll.child(
            div()
                .px_3()
                .py_6()
                .text_xs()
                .text_color(MUTED)
                .child("Loading calendar…"),
        );
    } else if upcoming.is_empty() {
        let msg = if state.eco_error.is_some() {
            "Economic calendar offline. Click Refresh to retry."
        } else {
            "No upcoming releases scheduled."
        };
        scroll = scroll.child(div().px_3().py_6().text_xs().text_color(MUTED).child(msg));
    } else {
        for (idx, event) in upcoming.iter().enumerate() {
            let (left_bar, badge_bg, badge_fg, badge_label) = match event.impact {
                EventImpact::High => (DOWN_FG, DOWN_BG, DOWN_FG, "HIGH"),
                EventImpact::Medium => (WARN_FG, WARN_BG, WARN_FG, "MED"),
                EventImpact::Low => (BORDER, NEUTRAL_BG, MUTED, "LOW"),
            };
            let ts_label = format_eco_timestamp(event.timestamp_utc, now_utc, tz);
            let rel_label = event
                .timestamp_utc
                .map(|ts| format_eco_relative(ts, now_utc))
                .unwrap_or_else(|| "—".to_string());
            let row_bg = if idx % 2 == 0 { CARD } else { ROW_ALT };

            let meta_line = match (event.forecast.as_deref(), event.previous.as_deref()) {
                (Some(f), Some(p)) => Some(format!("F: {f}  ·  P: {p}")),
                (Some(f), None) => Some(format!("F: {f}")),
                (None, Some(p)) => Some(format!("P: {p}")),
                (None, None) => None,
            };

            scroll = scroll.child(
                div()
                    .id(("eco-row", idx))
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .bg(row_bg)
                    .border_b_1()
                    .border_color(BORDER)
                    .child(div().w(px(3.)).flex_shrink_0().bg(left_bar))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .pl_2()
                            .pr_3()
                            .py_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(MUTED)
                                                    .whitespace_nowrap()
                                                    .child(ts_label),
                                            )
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(badge_bg)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(badge_fg)
                                                    .child(badge_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if event.impact == EventImpact::High {
                                                DOWN_FG
                                            } else {
                                                MUTED
                                            })
                                            .whitespace_nowrap()
                                            .child(rel_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_baseline()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(MUTED)
                                            .flex_shrink_0()
                                            .child(event.country.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(TEXT)
                                            .child(event.title.clone()),
                                    ),
                            )
                            .when_some(meta_line, |el, meta| {
                                el.child(div().text_size(px(10.5)).text_color(MUTED).child(meta))
                            }),
                    ),
            );
        }
    }

    div()
        .w(px(320.))
        .flex_shrink_0()
        .min_h_0()
        .flex()
        .flex_col()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(header)
        .child(scroll)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(title: &str, source: &str, ts: Option<i64>) -> NewsItem {
        NewsItem {
            title: title.to_string(),
            url: "https://example.com/news".to_string(),
            source: source.to_string(),
            timestamp_utc: ts,
        }
    }

    #[test]
    fn dial_arc_splits_and_wraps_past_midnight_across_timezones() {
        // Direct midnight wrap test: 22:00–06:00 -> [22.0, 24.0] and [0.0, 6.0].
        let wrapped = split_dial_arc(SessionId::Tokyo, 22.0, 6.0);
        assert_eq!(
            wrapped,
            vec![
                DialArcSegment {
                    session: SessionId::Tokyo,
                    start_hour: 22.0,
                    end_hour: 24.0,
                },
                DialArcSegment {
                    session: SessionId::Tokyo,
                    start_hour: 0.0,
                    end_hour: 6.0,
                },
            ]
        );

        // Wrap ending cleanly at midnight: 20:00–00:00 -> single [20.0, 24.0].
        let to_midnight = split_dial_arc(SessionId::NewYork, 20.0, 0.0);
        assert_eq!(
            to_midnight,
            vec![DialArcSegment {
                session: SessionId::NewYork,
                start_hour: 20.0,
                end_hour: 24.0,
            }]
        );

        // Real timezone conversion: Wed 2025-01-15 15:00:00 UTC.
        // In Tokyo (JST, UTC+9), New York (14:30–21:00 UTC) is 23:30–06:00 JST -> wraps midnight!
        let winter = 1_736_953_200;
        let arcs_tyo = build_dial_arcs(&[SessionId::NewYork], winter, DisplayTz::Tokyo);
        assert_eq!(arcs_tyo.len(), 2);
        assert_eq!(arcs_tyo[0].session, SessionId::NewYork);
        assert!((arcs_tyo[0].start_hour - 23.5).abs() < 1e-3);
        assert!((arcs_tyo[0].end_hour - 24.0).abs() < 1e-3);
        assert_eq!(arcs_tyo[1].session, SessionId::NewYork);
        assert!((arcs_tyo[1].start_hour - 0.0).abs() < 1e-3);
        assert!((arcs_tyo[1].end_hour - 6.0).abs() < 1e-3);
    }

    #[test]
    fn dial_arcs_emit_only_pure_enabled_sessions_with_no_overlap_wedge() {
        // Wed 2025-01-15 15:00:00 UTC is inside the London/NewYork overlap.
        let overlap_utc = 1_736_953_200;
        let enabled = [SessionId::London, SessionId::NewYork];
        let arcs = build_dial_arcs(&enabled, overlap_utc, DisplayTz::Utc);

        // Exactly 2 arcs: London (08:00–16:30) and NewYork (14:30–21:00). Zero overlap arc emitted!
        assert_eq!(arcs.len(), 2);
        assert!(arcs.iter().all(|a| enabled.contains(&a.session)));
        assert_ne!(session_color(SessionId::London), session_color(SessionId::NewYork));
        assert_eq!(dial_center_status(&enabled, overlap_utc), "LDN & NY");
    }

    #[test]
    fn news_prefs_defaults_and_backwards_compatible_serde() {
        // Default: London & New York ON, Tokyo/Berlin/Lagos OFF.
        let defaults = NewsPrefs::default();
        assert_eq!(defaults.display_tz, DisplayTz::Local);
        assert_eq!(
            defaults.enabled_sessions(),
            vec![SessionId::London, SessionId::NewYork]
        );

        // Empty JSON gets defaults.
        let from_empty: NewsPrefs = serde_json::from_str("{}").expect("empty json");
        assert_eq!(from_empty, defaults);

        // Legacy PR #118 JSON with clock_mode + show_lagos deserializes cleanly.
        let legacy = r#"{"clock_mode":"Countdown","display_tz":"NewYork","show_lagos":true,"show_berlin":false}"#;
        let decoded_legacy: NewsPrefs = serde_json::from_str(legacy).expect("legacy json");
        assert_eq!(decoded_legacy.display_tz, DisplayTz::NewYork);
        assert!(decoded_legacy.show_london);
        assert!(decoded_legacy.show_new_york);
        assert!(!decoded_legacy.show_tokyo);
        assert!(!decoded_legacy.show_berlin);
        assert!(decoded_legacy.show_lagos);

        // Toggling sessions updates enabled_sessions and round-trips through JSON.
        let mut toggled = defaults;
        toggled.toggle_session(SessionId::Tokyo);
        toggled.toggle_session(SessionId::Berlin);
        toggled.toggle_session(SessionId::NewYork);
        assert_eq!(
            toggled.enabled_sessions(),
            vec![SessionId::London, SessionId::Tokyo, SessionId::Berlin]
        );
        let json = serde_json::to_string(&toggled).expect("serialize");
        let round_trip: NewsPrefs = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(round_trip, toggled);
    }

    #[test]
    fn formats_eco_relative_countdown() {
        let now = 1_700_000_000;
        assert_eq!(format_eco_relative(now, now), "now");
        assert_eq!(format_eco_relative(now + 45, now), "now");
        assert_eq!(format_eco_relative(now - 59, now), "now");
        assert_eq!(format_eco_relative(now + 12 * 60, now), "in 12m");
        assert_eq!(format_eco_relative(now + 69 * 60, now), "in 1h 09m");
        assert_eq!(format_eco_relative(now + 26 * 3_600, now), "in 1d 2h");
        assert_eq!(format_eco_relative(now - 3 * 60, now), "3m ago");
        assert_eq!(format_eco_relative(now - 125 * 60, now), "2h 05m ago");
    }

    #[test]
    fn filters_items_case_insensitively_across_title_and_source() {
        let items = vec![
            sample_item("Gold surges above 2700", "Bloomberg", Some(100)),
            sample_item("Fed signals steady rates", "WSJ", Some(200)),
            sample_item("USD/JPY breaks resistance", "CNBC Markets", Some(300)),
            sample_item("Bitcoin ETF inflows jump", "CoinDesk", Some(400)),
        ];

        assert_eq!(filter_items(&items, "").len(), 4);
        assert_eq!(filter_items(&items, "   ").len(), 4);
        assert_eq!(filter_items(&items, "GOLD").len(), 1);
        assert_eq!(filter_items(&items, "fed")[0].source, "WSJ");
        assert_eq!(filter_items(&items, "coindesk")[0].source, "CoinDesk");
        assert!(filter_items(&items, "nfp").is_empty());
    }

    #[test]
    fn formats_updated_ago_and_row_timestamps() {
        assert_eq!(format_updated_ago(1_000, 1_000), "Updated just now");
        assert_eq!(format_updated_ago(1_000, 1_059), "Updated just now");
        assert_eq!(format_updated_ago(1_000, 1_060), "Updated 1m ago");
        assert_eq!(format_updated_ago(1_000, 1_240), "Updated 4m ago");
        assert_eq!(format_updated_ago(1_000, 8_200), "Updated 2h ago");
        assert_eq!(format_updated_ago(2_000, 1_000), "Updated just now");

        let now_utc = 1_798_634_460; // 2026-12-30 12:41:00 UTC
        let earlier_same_day = now_utc - 3_600;
        let next_day = now_utc + 86_400 + 7_200; // 2026-12-31 14:41:00 UTC

        assert_eq!(format_row_timestamp(None, now_utc, DisplayTz::Utc), "—");
        assert_eq!(
            format_row_timestamp(Some(earlier_same_day), now_utc, DisplayTz::Utc),
            "11:41"
        );
        assert_eq!(
            format_row_timestamp(Some(earlier_same_day), now_utc, DisplayTz::NewYork),
            "06:41"
        );
        assert_eq!(
            format_eco_timestamp(Some(next_day), now_utc, DisplayTz::Utc),
            "Dec 31 14:41"
        );
    }

    #[test]
    fn select_group_invalidates_inflight_generation_and_drops_stale_snapshot() {
        let mut state = NewsViewState::new(NewsPrefs::default());
        state.fetch_gen = state.fetch_gen.wrapping_add(1);
        let stale_gen = state.fetch_gen;
        state.loading = true;

        state.select_group(NewsGroup::Econ);
        assert_eq!(state.active_group, NewsGroup::Econ);
        assert!(!state.loading);
        assert!(state.fetch_gen > stale_gen);

        let stale_all = NewsSnapshot {
            group: NewsGroup::All,
            items: vec![sample_item("Old All headline", "Bloomberg", Some(100))],
            fetched_at_utc: 100,
            used_fallback: false,
            failed_sources: vec![],
        };
        state.apply_snapshot(stale_gen, stale_all);
        assert!(state.snapshot.is_none());

        let econ_gen = state.fetch_gen;
        let fresh_econ = NewsSnapshot {
            group: NewsGroup::Econ,
            items: vec![sample_item("CPI beats forecast", "WSJ", Some(200))],
            fetched_at_utc: 200,
            used_fallback: false,
            failed_sources: vec![],
        };
        state.apply_snapshot(econ_gen, fresh_econ.clone());
        assert_eq!(state.snapshot.as_ref(), Some(&fresh_econ));
    }
}
