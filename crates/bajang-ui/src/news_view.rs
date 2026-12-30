//! Minimal Bloomberg-style News Wire & DST-aware Session Clocks view.
//!
//! Powered by `bajang_data::news_feed` and `bajang_data::sessions`.
//! Pure dark density strictly using `theme.rs` tokens — zero charts.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bajang_data::news_feed::{NewsCache, NewsGroup, NewsItem, NewsSnapshot};
use bajang_data::sessions::{
    format_now_in_tz, is_eu_uk_dst, is_london_ny_overlap, is_us_dst, session_status_in_tz,
    DisplayTz, SessionConfig, SessionId,
};
use gpui::prelude::*;
use gpui::{deferred, div, px, App, Div, FontWeight, Rgba, Window};
use serde::{Deserialize, Serialize};

use crate::theme::{
    status_banner, ACCENT, ACCENT_DARK, BG, BORDER, CARD, DOWN_BG, DOWN_FG, MUTED, NEUTRAL_BG,
    NEUTRAL_FG, ROW_ALT, SCREENED_BG, SCREENED_FG, TEXT, UP_BG, UP_FG, WARN_BG, WARN_FG,
};

/// Active display mode for the session clock tiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClockMode {
    #[default]
    Clock,
    Countdown,
}

/// Persisted user preferences for the News Wire & Session Clocks view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsPrefs {
    #[serde(default)]
    pub clock_mode: ClockMode,
    #[serde(default = "default_display_tz")]
    pub display_tz: DisplayTz,
    #[serde(default)]
    pub show_lagos: bool,
    #[serde(default)]
    pub show_berlin: bool,
}

const fn default_display_tz() -> DisplayTz {
    DisplayTz::Local
}

impl Default for NewsPrefs {
    fn default() -> Self {
        Self {
            clock_mode: ClockMode::Clock,
            display_tz: default_display_tz(),
            show_lagos: false,
            show_berlin: false,
        }
    }
}

impl NewsPrefs {
    /// Core sessions (`Tokyo`, `London`, `NewYork`) are always enabled;
    /// optional extras (`Lagos`, `Berlin`) are included when toggled ON.
    pub fn enabled_sessions(&self) -> Vec<SessionId> {
        let mut sessions = vec![SessionId::Tokyo, SessionId::London, SessionId::NewYork];
        if self.show_lagos {
            sessions.push(SessionId::Lagos);
        }
        if self.show_berlin {
            sessions.push(SessionId::Berlin);
        }
        sessions
    }
}

/// Runtime state for the News Wire & Session Clocks view.
pub struct NewsViewState {
    pub prefs: NewsPrefs,
    pub active_group: NewsGroup,
    pub search_query: String,
    pub search_focused: bool,
    pub tz_dropdown_open: bool,
    pub cache: Arc<NewsCache>,
    pub snapshot: Option<NewsSnapshot>,
    pub loading: bool,
    pub error_message: Option<String>,
    pub fetch_gen: u64,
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
            cache: Arc::new(NewsCache::default()),
            snapshot: None,
            loading: false,
            error_message: None,
            fetch_gen: 0,
            now_utc: unix_now_utc(),
            ticker_running: false,
        }
    }

    /// Switch the active news group, invalidating any in-flight fetch generation
    /// and clearing `loading` so the new group can fetch immediately.
    pub fn select_group(&mut self, group: NewsGroup) {
        self.active_group = group;
        self.tz_dropdown_open = false;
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

/// Short timezone badge displayed next to each session name.
pub fn session_tz_badge(id: SessionId, now_utc: i64) -> &'static str {
    match id {
        SessionId::Tokyo => "JST",
        SessionId::London => {
            if is_eu_uk_dst(now_utc) {
                "BST"
            } else {
                "GMT"
            }
        }
        SessionId::NewYork => "ET",
        SessionId::Lagos => "WAT",
        SessionId::Berlin => {
            if is_eu_uk_dst(now_utc) {
                "CEST"
            } else {
                "CET"
            }
        }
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

/// Format a news item timestamp in `tz`: `"HH:MM"` when on the same day as
/// `now_utc`, or `"Dec 29"` for older dates. Missing timestamps return `"—"`.
pub fn format_row_timestamp(timestamp_utc: Option<i64>, now_utc: i64, tz: DisplayTz) -> String {
    let Some(ts) = timestamp_utc else {
        return "—".to_string();
    };

    let same_day = match (
        known_tz_offset_secs(tz, ts),
        known_tz_offset_secs(tz, now_utc),
    ) {
        (Some(ts_off), Some(now_off)) => {
            (ts + ts_off).div_euclid(86_400) == (now_utc + now_off).div_euclid(86_400)
        }
        _ => {
            // For DisplayTz::Local we compare HH:MM directly within a 24h window.
            let delta = now_utc - ts;
            if (0..86_400).contains(&delta) {
                let ts_hhmm = format_now_in_tz(ts, tz);
                let now_hhmm = format_now_in_tz(now_utc, tz);
                ts_hhmm <= now_hhmm
            } else {
                false
            }
        }
    };

    if same_day {
        let full = format_now_in_tz(ts, tz);
        full.get(..5).unwrap_or(&full).to_string()
    } else {
        let offset = known_tz_offset_secs(tz, ts).unwrap_or(0);
        let (_, month, day) = civil_date_from_unix(ts + offset);
        format!("{} {:02}", month_short(month), day)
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

fn session_display_label(id: SessionId) -> &'static str {
    match id {
        SessionId::Lagos => "Lagos / NGX",
        other => other.label(),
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
    SetClockMode(ClockMode),
    ToggleTzDropdown,
    SelectDisplayTz(DisplayTz),
    ToggleLagos,
    ToggleBerlin,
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
    let session_strip = render_session_strip(state, on_action.clone());
    let news_wire = render_news_wire(state, on_action);

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .gap_3()
        .overflow_hidden()
        .child(session_strip)
        .child(news_wire)
}

fn render_session_strip(
    state: &NewsViewState,
    on_action: impl Fn(NewsAction, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let now_utc = state.now_utc;
    let prefs = state.prefs;
    let overlap = is_london_ny_overlap(now_utc);

    // Header left: label + optional LDN/NY OVERLAP pill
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
        .when(overlap, |el| {
            el.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(UP_BG)
                    .border_1()
                    .border_color(UP_FG)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(UP_FG)
                    .child("LDN/NY OVERLAP"),
            )
        });

    // Segmented Clock | Countdown pill
    let on_clock = on_action.clone();
    let on_countdown = on_action.clone();
    let mode_toggle = div()
        .flex()
        .flex_row()
        .items_center()
        .rounded_md()
        .bg(ROW_ALT)
        .border_1()
        .border_color(BORDER)
        .overflow_hidden()
        .child(
            div()
                .id("news-mode-clock")
                .px_2p5()
                .py_1()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(if prefs.clock_mode == ClockMode::Clock {
                    ACCENT
                } else {
                    ROW_ALT
                })
                .text_color(if prefs.clock_mode == ClockMode::Clock {
                    ACCENT_DARK
                } else {
                    MUTED
                })
                .child("Clock")
                .on_click(move |_, w, cx| on_clock(NewsAction::SetClockMode(ClockMode::Clock), w, cx)),
        )
        .child(
            div()
                .id("news-mode-countdown")
                .px_2p5()
                .py_1()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(if prefs.clock_mode == ClockMode::Countdown {
                    ACCENT
                } else {
                    ROW_ALT
                })
                .text_color(if prefs.clock_mode == ClockMode::Countdown {
                    ACCENT_DARK
                } else {
                    MUTED
                })
                .child("Countdown")
                .on_click(move |_, w, cx| {
                    on_countdown(NewsAction::SetClockMode(ClockMode::Countdown), w, cx)
                }),
        );

    // Opaque deferred TZ dropdown
    let on_tz_toggle = on_action.clone();
    let tz_menu = state.tz_dropdown_open.then(|| {
        let mut menu = div()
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
        for &tz in DisplayTz::all() {
            let selected = tz == prefs.display_tz;
            let on_pick = on_action.clone();
            menu = menu.child(
                div()
                    .id(format!("news-tz-opt-{}", tz.short_code()))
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
                    .child(tz.label())
                    .on_click(move |_, w, cx| on_pick(NewsAction::SelectDisplayTz(tz), w, cx)),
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
                .child(format!("TZ: {} ▾", prefs.display_tz.short_code()))
                .on_click(move |_, w, cx| on_tz_toggle(NewsAction::ToggleTzDropdown, w, cx)),
        )
        .when_some(tz_menu, |el, menu| el.child(deferred(menu).with_priority(2)));

    // Compact extra session toggles: + Lagos / + Berlin
    let on_lagos = on_action.clone();
    let lagos_pill = div()
        .id("news-toggle-lagos")
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .whitespace_nowrap()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if prefs.show_lagos {
            SCREENED_BG
        } else {
            ROW_ALT
        })
        .border_1()
        .border_color(if prefs.show_lagos {
            SCREENED_FG
        } else {
            BORDER
        })
        .text_color(if prefs.show_lagos { SCREENED_FG } else { MUTED })
        .hover(|s| s.border_color(ACCENT))
        .child(if prefs.show_lagos {
            "Lagos"
        } else {
            "+ Lagos"
        })
        .on_click(move |_, w, cx| on_lagos(NewsAction::ToggleLagos, w, cx));

    let on_berlin = on_action.clone();
    let berlin_pill = div()
        .id("news-toggle-berlin")
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .whitespace_nowrap()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if prefs.show_berlin {
            SCREENED_BG
        } else {
            ROW_ALT
        })
        .border_1()
        .border_color(if prefs.show_berlin {
            SCREENED_FG
        } else {
            BORDER
        })
        .text_color(if prefs.show_berlin {
            SCREENED_FG
        } else {
            MUTED
        })
        .hover(|s| s.border_color(ACCENT))
        .child(if prefs.show_berlin {
            "Berlin"
        } else {
            "+ Berlin"
        })
        .on_click(move |_, w, cx| on_berlin(NewsAction::ToggleBerlin, w, cx));

    let controls = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(mode_toggle)
        .child(tz_dropdown)
        .child(lagos_pill)
        .child(berlin_pill);

    let header_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(header_left)
        .child(controls);

    // Session clock tiles
    let tiles = prefs.enabled_sessions().into_iter().map(|id| {
        let cfg = SessionConfig {
            enabled: true,
            custom_open_minutes: None,
            custom_close_minutes: None,
        };
        let status = session_status_in_tz(id, &cfg, now_utc, prefs.display_tz);
        let tz_badge = session_tz_badge(id, now_utc);
        let primary = match prefs.clock_mode {
            ClockMode::Clock => div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child(status.current_local_time_hhmmss.clone()),
            ClockMode::Countdown => {
                let prefix = if status.is_open {
                    "Closes in "
                } else {
                    "Opens in "
                };
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if status.is_open { UP_FG } else { TEXT })
                    .child(format!("{prefix}{}", status.formatted_countdown))
            }
        };

        div()
            .flex_1()
            .min_w(px(155.))
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(ROW_ALT)
            .border_1()
            .border_color(if status.is_open { UP_BG } else { BORDER })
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(TEXT)
                                    .child(session_display_label(id)),
                            )
                            .child(div().text_xs().text_color(MUTED).child(tz_badge)),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(if status.is_open { UP_BG } else { NEUTRAL_BG })
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if status.is_open { UP_FG } else { MUTED })
                            .child(if status.is_open { "OPEN" } else { "CLOSED" }),
                    ),
            )
            .child(primary)
            .child(
                div().text_xs().text_color(MUTED).child(format!(
                    "Open {}–{}",
                    status.open_in_display_tz, status.close_in_display_tz
                )),
            )
    });

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2p5()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(header_row)
        .child(div().flex().flex_row().flex_wrap().gap_2().children(tiles))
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
        .w(px(230.))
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

    // Table header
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
        .child(div().w(px(58.)).flex_shrink_0().child("TIME"))
        .child(div().w(px(136.)).flex_shrink_0().child("SOURCE"))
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
            let row_bg = if idx % 2 == 0 { CARD } else { ROW_ALT };
            let (badge_bg, badge_fg) = source_badge_colors(&item.source);
            let ts_label =
                format_row_timestamp(item.timestamp_utc, state.now_utc, state.prefs.display_tz);
            let url = item.url.clone();
            let on_open = on_action.clone();

            scroll = scroll.child(
                div()
                    .id(("news-row", idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .bg(row_bg)
                    .border_b_1()
                    .border_color(BORDER)
                    .cursor_pointer()
                    .hover(|s| s.bg(BG))
                    .on_click(move |_, w, cx| on_open(NewsAction::OpenUrl(url.clone()), w, cx))
                    .child(
                        div()
                            .w(px(58.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(MUTED)
                            .whitespace_nowrap()
                            .child(ts_label),
                    )
                    .child(
                        div().w(px(136.)).flex_shrink_0().child(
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
            );
        }
    }

    div()
        .flex_1()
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
    fn filters_items_case_insensitively_across_title_and_source() {
        let items = vec![
            sample_item("Gold surges above 2700", "Bloomberg", Some(100)),
            sample_item("Fed signals steady rates", "WSJ", Some(200)),
            sample_item("USD/JPY breaks resistance", "CNBC Markets", Some(300)),
            sample_item("Bitcoin ETF inflows jump", "CoinDesk", Some(400)),
        ];

        assert_eq!(filter_items(&items, "").len(), 4);
        assert_eq!(filter_items(&items, "   ").len(), 4);

        let gold = filter_items(&items, "GOLD");
        assert_eq!(gold.len(), 1);
        assert_eq!(gold[0].title, "Gold surges above 2700");

        let fed = filter_items(&items, "fed");
        assert_eq!(fed.len(), 1);
        assert_eq!(fed[0].source, "WSJ");

        let jpy = filter_items(&items, "jpy");
        assert_eq!(jpy.len(), 1);
        assert_eq!(jpy[0].title, "USD/JPY breaks resistance");

        let by_source = filter_items(&items, "coindesk");
        assert_eq!(by_source.len(), 1);
        assert_eq!(by_source[0].source, "CoinDesk");

        assert!(filter_items(&items, "nfp").is_empty());
    }

    #[test]
    fn default_news_prefs_use_clock_mode_and_core_sessions_only() {
        let prefs = NewsPrefs::default();
        assert_eq!(prefs.clock_mode, ClockMode::Clock);
        assert_eq!(prefs.display_tz, DisplayTz::Local);
        assert!(!prefs.show_lagos);
        assert!(!prefs.show_berlin);
        assert_eq!(
            prefs.enabled_sessions(),
            vec![SessionId::Tokyo, SessionId::London, SessionId::NewYork]
        );

        let mut with_extras = prefs;
        with_extras.show_lagos = true;
        with_extras.show_berlin = true;
        assert_eq!(
            with_extras.enabled_sessions(),
            vec![
                SessionId::Tokyo,
                SessionId::London,
                SessionId::NewYork,
                SessionId::Lagos,
                SessionId::Berlin,
            ]
        );
    }

    #[test]
    fn news_prefs_serde_round_trips_and_defaults_missing_fields() {
        let empty: NewsPrefs = serde_json::from_str("{}").expect("empty JSON defaults");
        assert_eq!(empty, NewsPrefs::default());

        let partial: NewsPrefs =
            serde_json::from_str(r#"{"show_lagos":true}"#).expect("partial JSON defaults");
        assert_eq!(partial.clock_mode, ClockMode::Clock);
        assert_eq!(partial.display_tz, DisplayTz::Local);
        assert!(partial.show_lagos);
        assert!(!partial.show_berlin);

        let full = NewsPrefs {
            clock_mode: ClockMode::Countdown,
            display_tz: DisplayTz::NewYork,
            show_lagos: true,
            show_berlin: true,
        };
        let encoded = serde_json::to_string(&full).expect("serialize");
        let decoded: NewsPrefs = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, full);
    }

    #[test]
    fn formats_updated_ago_and_row_timestamps() {
        assert_eq!(format_updated_ago(1_000, 1_000), "Updated just now");
        assert_eq!(format_updated_ago(1_000, 1_059), "Updated just now");
        assert_eq!(format_updated_ago(1_000, 1_060), "Updated 1m ago");
        assert_eq!(format_updated_ago(1_000, 1_240), "Updated 4m ago");
        assert_eq!(format_updated_ago(1_000, 8_200), "Updated 2h ago");
        // Clock skew clamping.
        assert_eq!(format_updated_ago(2_000, 1_000), "Updated just now");

        // 2026-12-30 12:41:00 UTC = 1_798_634_460
        let now_utc = 1_798_634_460;
        let earlier_same_day = now_utc - 3_600; // 11:41 UTC
        let prev_day = now_utc - 86_400; // 2026-12-29 12:41 UTC

        assert_eq!(format_row_timestamp(None, now_utc, DisplayTz::Utc), "—");
        assert_eq!(
            format_row_timestamp(Some(earlier_same_day), now_utc, DisplayTz::Utc),
            "11:41"
        );
        // Same instant in New York (EST, UTC-5): 06:41
        assert_eq!(
            format_row_timestamp(Some(earlier_same_day), now_utc, DisplayTz::NewYork),
            "06:41"
        );
        // Older date formats as "MMM DD".
        assert_eq!(
            format_row_timestamp(Some(prev_day), now_utc, DisplayTz::Utc),
            "Dec 29"
        );
    }

    #[test]
    fn session_tz_badges_respect_dst() {
        // Winter: 2025-01-15 12:00:00 UTC (1_736_942_400)
        let winter = 1_736_942_400;
        assert_eq!(session_tz_badge(SessionId::Tokyo, winter), "JST");
        assert_eq!(session_tz_badge(SessionId::London, winter), "GMT");
        assert_eq!(session_tz_badge(SessionId::NewYork, winter), "ET");
        assert_eq!(session_tz_badge(SessionId::Lagos, winter), "WAT");
        assert_eq!(session_tz_badge(SessionId::Berlin, winter), "CET");

        // Summer: 2025-07-16 12:00:00 UTC (1_752_667_200)
        let summer = 1_752_667_200;
        assert_eq!(session_tz_badge(SessionId::Tokyo, summer), "JST");
        assert_eq!(session_tz_badge(SessionId::London, summer), "BST");
        assert_eq!(session_tz_badge(SessionId::NewYork, summer), "ET");
        assert_eq!(session_tz_badge(SessionId::Lagos, summer), "WAT");
        assert_eq!(session_tz_badge(SessionId::Berlin, summer), "CEST");
    }

    #[test]
    fn select_group_invalidates_inflight_generation_and_drops_stale_snapshot() {
        let mut state = NewsViewState::new(NewsPrefs::default());
        assert_eq!(state.active_group, NewsGroup::All);
        assert_eq!(state.fetch_gen, 0);

        // Simulate starting a fetch for All.
        state.fetch_gen = state.fetch_gen.wrapping_add(1);
        let stale_gen = state.fetch_gen;
        state.loading = true;

        // User switches to Econ while All is still in flight.
        state.select_group(NewsGroup::Econ);
        assert_eq!(state.active_group, NewsGroup::Econ);
        assert!(!state.loading, "loading guard must clear so Econ fetches immediately");
        assert!(state.fetch_gen > stale_gen);

        // Stale All snapshot arrives late and must be ignored.
        let stale_all = NewsSnapshot {
            group: NewsGroup::All,
            items: vec![sample_item("Old All headline", "Bloomberg", Some(100))],
            fetched_at_utc: 100,
            used_fallback: false,
            failed_sources: vec![],
        };
        state.apply_snapshot(stale_gen, stale_all);
        assert!(state.snapshot.is_none());

        // New Econ fetch completes and updates snapshot cleanly.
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

        // Even another stale Econ snapshot with an old generation is dropped.
        let older_econ = NewsSnapshot {
            group: NewsGroup::Econ,
            items: vec![sample_item("Stale Econ headline", "CNBC", Some(50))],
            fetched_at_utc: 50,
            used_fallback: false,
            failed_sources: vec![],
        };
        state.apply_snapshot(stale_gen, older_econ);
        assert_eq!(state.snapshot.as_ref(), Some(&fresh_econ));
    }
}
