//! DST-aware market session schedules, world clocks, countdowns, and
//! timezone display conversion.
//!
//! Default session hours (Mon–Fri, local exchange time):
//! - `Tokyo` (`Asia/Tokyo`, JST UTC+9, no DST): **09:00–15:00** (TSE cash session).
//! - `London` (`Europe/London`, GMT/BST UTC+0/+1, UK DST): **08:00–16:30** (LSE).
//! - `NewYork` (`America/New_York`, EST/EDT UTC-5/-4, US DST): **09:30–16:00** (NYSE/NASDAQ RTH).
//! - `Lagos` (`Africa/Lagos`, WAT UTC+1, no DST): **10:00–14:30** (NGX).
//! - `Berlin` (`Europe/Berlin`, CET/CEST UTC+1/+2, EU DST): **09:00–17:30** (Xetra).
//!
//! US DST follows the 2nd Sunday of March (07:00 UTC) to 1st Sunday of November
//! (06:00 UTC). UK and EU DST both follow the last Sunday of March (01:00 UTC)
//! to last Sunday of October (01:00 UTC).

use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate, NaiveTime, Timelike, Utc, Weekday};
use serde::{Deserialize, Serialize};

const DAY_SECS: i64 = 86_400;

/// Display timezone options for formatting clocks and session hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisplayTz {
    Local,
    Utc,
    NewYork,
    London,
    Lagos,
    Berlin,
    Tokyo,
}

impl DisplayTz {
    pub const ALL: [Self; 7] = [
        Self::Local,
        Self::Utc,
        Self::NewYork,
        Self::London,
        Self::Lagos,
        Self::Berlin,
        Self::Tokyo,
    ];

    pub const fn all() -> &'static [Self] {
        &Self::ALL
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Utc => "UTC",
            Self::NewYork => "New York",
            Self::London => "London",
            Self::Lagos => "Lagos",
            Self::Berlin => "Berlin",
            Self::Tokyo => "Tokyo",
        }
    }

    pub const fn short_code(self) -> &'static str {
        match self {
            Self::Local => "LOC",
            Self::Utc => "UTC",
            Self::NewYork => "NY",
            Self::London => "LDN",
            Self::Lagos => "WAT",
            Self::Berlin => "BER",
            Self::Tokyo => "TYO",
        }
    }
}

/// Supported market sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionId {
    Tokyo,
    London,
    NewYork,
    Lagos,
    Berlin,
}

impl SessionId {
    pub const ALL: [Self; 5] = [
        Self::Tokyo,
        Self::London,
        Self::NewYork,
        Self::Lagos,
        Self::Berlin,
    ];

    pub const fn all() -> &'static [Self] {
        &Self::ALL
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tokyo => "Tokyo",
            Self::London => "London",
            Self::NewYork => "New York",
            Self::Lagos => "Lagos",
            Self::Berlin => "Berlin",
        }
    }

    pub const fn short_code(self) -> &'static str {
        match self {
            Self::Tokyo => "TYO",
            Self::London => "LDN",
            Self::NewYork => "NY",
            Self::Lagos => "LOS",
            Self::Berlin => "BER",
        }
    }

    /// Core sessions (`Tokyo`, `London`, `NewYork`) default ON; regional
    /// extras (`Lagos`, `Berlin`) default OFF.
    pub const fn default_enabled(self) -> bool {
        matches!(self, Self::Tokyo | Self::London | Self::NewYork)
    }

    /// Default local opening time in minutes since midnight.
    pub const fn default_open_minutes(self) -> u16 {
        match self {
            Self::Tokyo => 9 * 60,        // 09:00 JST
            Self::London => 8 * 60,       // 08:00 GMT/BST
            Self::NewYork => 9 * 60 + 30, // 09:30 EST/EDT
            Self::Lagos => 10 * 60,       // 10:00 WAT
            Self::Berlin => 9 * 60,       // 09:00 CET/CEST
        }
    }

    /// Default local closing time in minutes since midnight.
    pub const fn default_close_minutes(self) -> u16 {
        match self {
            Self::Tokyo => 15 * 60,        // 15:00 JST
            Self::London => 16 * 60 + 30,  // 16:30 GMT/BST
            Self::NewYork => 16 * 60,      // 16:00 EST/EDT
            Self::Lagos => 14 * 60 + 30,   // 14:30 WAT
            Self::Berlin => 17 * 60 + 30,  // 17:30 CET/CEST
        }
    }

    const fn display_tz(self) -> DisplayTz {
        match self {
            Self::Tokyo => DisplayTz::Tokyo,
            Self::London => DisplayTz::London,
            Self::NewYork => DisplayTz::NewYork,
            Self::Lagos => DisplayTz::Lagos,
            Self::Berlin => DisplayTz::Berlin,
        }
    }
}

/// Per-session enable flag and optional custom local open/close overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfig {
    pub enabled: bool,
    pub custom_open_minutes: Option<u16>,
    pub custom_close_minutes: Option<u16>,
}

impl SessionConfig {
    pub const fn default_for(id: SessionId) -> Self {
        Self {
            enabled: id.default_enabled(),
            custom_open_minutes: None,
            custom_close_minutes: None,
        }
    }

    fn effective_hours(self, id: SessionId) -> (u16, u16) {
        let open = self
            .custom_open_minutes
            .filter(|&m| m < 1_440)
            .unwrap_or_else(|| id.default_open_minutes());
        let close = self
            .custom_close_minutes
            .filter(|&m| m <= 1_440)
            .unwrap_or_else(|| id.default_close_minutes());
        if open < close {
            (open, close)
        } else {
            (id.default_open_minutes(), id.default_close_minutes())
        }
    }
}

/// Computed live status for a single market session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub id: SessionId,
    pub is_open: bool,
    pub current_local_time_hhmmss: String,
    pub countdown_secs: u64,
    pub formatted_countdown: String,
    pub open_in_display_tz: String,
    pub close_in_display_tz: String,
}

fn nth_sunday(year: i32, month: u32, n: u32) -> u32 {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid date");
    let offset_to_sunday = (7 - first.weekday().num_days_from_sunday()) % 7;
    1 + offset_to_sunday + 7 * (n - 1)
}

fn last_sunday(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_first = NaiveDate::from_ymd_opt(next_y, next_m, 1).expect("valid date");
    let last_day = next_first.pred_opt().expect("valid prev date");
    last_day.day() - last_day.weekday().num_days_from_sunday()
}

fn utc_epoch(year: i32, month: u32, day: u32, hour: u32) -> i64 {
    NaiveDate::from_ymd_opt(year, month, day)
        .expect("valid date")
        .and_hms_opt(hour, 0, 0)
        .expect("valid time")
        .and_utc()
        .timestamp()
}

/// Returns `true` when `utc_ts` falls within US Daylight Saving Time (EDT).
pub fn is_us_dst(utc_ts: i64) -> bool {
    let year = utc_datetime(utc_ts).year();
    let start = utc_epoch(year, 3, nth_sunday(year, 3, 2), 7);
    let end = utc_epoch(year, 11, nth_sunday(year, 11, 1), 6);
    utc_ts >= start && utc_ts < end
}

/// Returns `true` when `utc_ts` falls within UK/EU Daylight Saving Time (BST/CEST).
pub fn is_eu_uk_dst(utc_ts: i64) -> bool {
    let year = utc_datetime(utc_ts).year();
    let start = utc_epoch(year, 3, last_sunday(year, 3), 1);
    let end = utc_epoch(year, 10, last_sunday(year, 10), 1);
    utc_ts >= start && utc_ts < end
}

fn tz_offset_secs(tz: DisplayTz, utc_ts: i64) -> i32 {
    match tz {
        DisplayTz::Local => {
            let dt = utc_datetime(utc_ts).with_timezone(&Local);
            dt.offset().local_minus_utc()
        }
        DisplayTz::Utc => 0,
        DisplayTz::NewYork => {
            if is_us_dst(utc_ts) {
                -4 * 3_600
            } else {
                -5 * 3_600
            }
        }
        DisplayTz::London => {
            if is_eu_uk_dst(utc_ts) {
                3_600
            } else {
                0
            }
        }
        DisplayTz::Lagos => 3_600, // WAT is fixed UTC+1, no DST
        DisplayTz::Berlin => {
            if is_eu_uk_dst(utc_ts) {
                2 * 3_600
            } else {
                3_600
            }
        }
        DisplayTz::Tokyo => 9 * 3_600, // JST is fixed UTC+9, no DST
    }
}

fn utc_datetime(utc_ts: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(utc_ts, 0).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

pub(crate) fn datetime_in_tz(utc_ts: i64, tz: DisplayTz) -> DateTime<FixedOffset> {
    let offset = FixedOffset::east_opt(tz_offset_secs(tz, utc_ts))
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("zero offset"));
    utc_datetime(utc_ts).with_timezone(&offset)
}

fn local_minutes_to_utc(date: NaiveDate, minutes: u16, tz: DisplayTz) -> i64 {
    let total_secs = i64::from(minutes) * 60;
    let base_utc = if total_secs >= DAY_SECS {
        date.succ_opt()
            .expect("valid next date")
            .and_time(NaiveTime::MIN)
            .and_utc()
            .timestamp()
    } else {
        date.and_hms_opt(u32::from(minutes / 60), u32::from(minutes % 60), 0)
            .expect("valid time")
            .and_utc()
            .timestamp()
    };

    // Approximate offset once using the wall-clock timestamp, then refine once
    // so DST transition mornings land on the exact UTC instant.
    let first_offset = i64::from(tz_offset_secs(tz, base_utc));
    let approx_utc = base_utc - first_offset;
    let exact_offset = i64::from(tz_offset_secs(tz, approx_utc));
    base_utc - exact_offset
}

fn is_weekday(date: NaiveDate) -> bool {
    !matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

fn next_weekday_on_or_after(mut date: NaiveDate) -> NaiveDate {
    while !is_weekday(date) {
        date = date.succ_opt().expect("valid next date");
    }
    date
}

/// Format a countdown duration in seconds as `HH:MM:SS`, or `Dd HH:MM:SS`
/// when 24 hours or longer.
pub fn format_countdown(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hours = rem / 3_600;
    let mins = (rem % 3_600) / 60;
    let s = rem % 60;
    if days > 0 {
        format!("{days}d {hours:02}:{mins:02}:{s:02}")
    } else {
        format!("{hours:02}:{mins:02}:{s:02}")
    }
}

/// Format the wall-clock time `HH:MM:SS` for `now_utc` in `tz`.
pub fn format_now_in_tz(now_utc: i64, tz: DisplayTz) -> String {
    let dt = datetime_in_tz(now_utc, tz);
    format!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second())
}

fn format_hhmm_in_tz(utc_ts: i64, tz: DisplayTz) -> String {
    let dt = datetime_in_tz(utc_ts, tz);
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

/// Compute DST-aware status for `id` at `now_utc`, formatting open/close times
/// in UTC.
pub fn session_status(id: SessionId, cfg: &SessionConfig, now_utc: i64) -> SessionStatus {
    session_status_in_tz(id, cfg, now_utc, DisplayTz::Utc)
}

/// Compute DST-aware status for `id` at `now_utc`, formatting open/close times
/// in `display_tz`.
pub fn session_status_in_tz(
    id: SessionId,
    cfg: &SessionConfig,
    now_utc: i64,
    display_tz: DisplayTz,
) -> SessionStatus {
    let session_tz = id.display_tz();
    let local_now = datetime_in_tz(now_utc, session_tz);
    let local_date = local_now.date_naive();
    let (open_min, close_min) = cfg.effective_hours(id);

    let today_open = local_minutes_to_utc(local_date, open_min, session_tz);
    let today_close = local_minutes_to_utc(local_date, close_min, session_tz);

    let (is_open, countdown_secs, ref_open_utc, ref_close_utc) =
        if cfg.enabled && is_weekday(local_date) && now_utc >= today_open && now_utc < today_close {
            (
                true,
                (today_close - now_utc) as u64,
                today_open,
                today_close,
            )
        } else {
            let next_date = if is_weekday(local_date) && now_utc < today_open {
                local_date
            } else {
                next_weekday_on_or_after(local_date.succ_opt().expect("valid next date"))
            };
            let next_open = local_minutes_to_utc(next_date, open_min, session_tz);
            let next_close = local_minutes_to_utc(next_date, close_min, session_tz);
            (
                false,
                (next_open - now_utc).max(0) as u64,
                next_open,
                next_close,
            )
        };

    SessionStatus {
        id,
        is_open,
        current_local_time_hhmmss: format!(
            "{:02}:{:02}:{:02}",
            local_now.hour(),
            local_now.minute(),
            local_now.second()
        ),
        countdown_secs,
        formatted_countdown: format_countdown(countdown_secs),
        open_in_display_tz: format_hhmm_in_tz(ref_open_utc, display_tz),
        close_in_display_tz: format_hhmm_in_tz(ref_close_utc, display_tz),
    }
}

/// Returns `true` when both default `London` and `NewYork` sessions are open.
pub fn is_london_ny_overlap(now_utc: i64) -> bool {
    let ldn = session_status(
        SessionId::London,
        &SessionConfig::default_for(SessionId::London),
        now_utc,
    );
    let ny = session_status(
        SessionId::NewYork,
        &SessionConfig::default_for(SessionId::NewYork),
        now_utc,
    );
    ldn.is_open && ny.is_open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, s)
            .unwrap()
            .and_utc()
            .timestamp()
    }

    #[test]
    fn weekday_open_and_closed_in_winter() {
        // Wed 2025-01-15 15:00:00 UTC:
        // - NY (EST, UTC-5): 10:00:00 -> open (09:30–16:00), closes 21:00 UTC (6h = 21600s)
        // - London (GMT, UTC+0): 15:00:00 -> open (08:00–16:30), closes 16:30 UTC (90m = 5400s)
        // - Tokyo (JST, UTC+9): 00:00:00 Thu 2025-01-16 -> closed, opens 09:00 JST (9h = 32400s)
        let now = ts(2025, 1, 15, 15, 0, 0);

        let ny = session_status(
            SessionId::NewYork,
            &SessionConfig::default_for(SessionId::NewYork),
            now,
        );
        assert!(ny.is_open);
        assert_eq!(ny.current_local_time_hhmmss, "10:00:00");
        assert_eq!(ny.countdown_secs, 6 * 3_600);
        assert_eq!(ny.formatted_countdown, "06:00:00");
        assert_eq!(ny.open_in_display_tz, "14:30");
        assert_eq!(ny.close_in_display_tz, "21:00");

        let ldn = session_status(
            SessionId::London,
            &SessionConfig::default_for(SessionId::London),
            now,
        );
        assert!(ldn.is_open);
        assert_eq!(ldn.current_local_time_hhmmss, "15:00:00");
        assert_eq!(ldn.countdown_secs, 90 * 60);
        assert_eq!(ldn.open_in_display_tz, "08:00");
        assert_eq!(ldn.close_in_display_tz, "16:30");

        let tyo = session_status(
            SessionId::Tokyo,
            &SessionConfig::default_for(SessionId::Tokyo),
            now,
        );
        assert!(!tyo.is_open);
        assert_eq!(tyo.current_local_time_hhmmss, "00:00:00");
        assert_eq!(tyo.countdown_secs, 9 * 3_600);
        assert_eq!(tyo.open_in_display_tz, "00:00");
        assert_eq!(tyo.close_in_display_tz, "06:00");
    }

    #[test]
    fn dst_summer_shifts_ny_and_london_and_berlin_not_lagos() {
        // Wed 2025-07-16 14:00:00 UTC:
        // - NY (EDT, UTC-4): 10:00:00 (open 13:30–20:00 UTC)
        // - London (BST, UTC+1): 15:00:00 (open 07:00–15:30 UTC)
        // - Berlin (CEST, UTC+2): 16:00:00 (open 07:00–15:30 UTC -> closed)
        // - Lagos (WAT, UTC+1, no DST): 15:00:00 (open 09:00–13:30 UTC -> closed)
        let summer = ts(2025, 7, 16, 14, 0, 0);

        let ny = session_status(
            SessionId::NewYork,
            &SessionConfig::default_for(SessionId::NewYork),
            summer,
        );
        assert!(ny.is_open);
        assert_eq!(ny.open_in_display_tz, "13:30");
        assert_eq!(ny.close_in_display_tz, "20:00");

        let ldn = session_status(
            SessionId::London,
            &SessionConfig::default_for(SessionId::London),
            summer,
        );
        assert!(ldn.is_open);
        assert_eq!(ldn.open_in_display_tz, "07:00");
        assert_eq!(ldn.close_in_display_tz, "15:30");

        let enabled_cfg = SessionConfig {
            enabled: true,
            custom_open_minutes: None,
            custom_close_minutes: None,
        };

        let ber_summer = session_status(SessionId::Berlin, &enabled_cfg, summer);
        assert!(ber_summer.is_open); // 16:00 CEST is inside 09:00–17:30 CEST
        assert_eq!(ber_summer.open_in_display_tz, "07:00");
        assert_eq!(ber_summer.close_in_display_tz, "15:30");

        let ber_winter = session_status(
            SessionId::Berlin,
            &enabled_cfg,
            ts(2025, 1, 15, 14, 0, 0),
        );
        assert!(ber_winter.is_open);
        assert_eq!(ber_winter.open_in_display_tz, "08:00");
        assert_eq!(ber_winter.close_in_display_tz, "16:30");

        // Lagos stays UTC+1 year-round (10:00–14:30 WAT == 09:00–13:30 UTC).
        let lagos_summer = session_status(SessionId::Lagos, &enabled_cfg, summer);
        assert!(!lagos_summer.is_open);
        assert_eq!(lagos_summer.current_local_time_hhmmss, "15:00:00");
        assert_eq!(lagos_summer.open_in_display_tz, "09:00");
        assert_eq!(lagos_summer.close_in_display_tz, "13:30");

        let lagos_winter = session_status(
            SessionId::Lagos,
            &enabled_cfg,
            ts(2025, 1, 15, 10, 0, 0),
        );
        assert!(lagos_winter.is_open);
        assert_eq!(lagos_winter.current_local_time_hhmmss, "11:00:00");
        assert_eq!(lagos_winter.open_in_display_tz, "09:00");
        assert_eq!(lagos_winter.close_in_display_tz, "13:30");
    }

    #[test]
    fn weekend_rolls_over_to_monday_open() {
        // Sat 2025-01-18 12:00:00 UTC.
        // Next London open: Mon 2025-01-20 08:00:00 UTC (1d 20:00:00 = 158_400s).
        let sat = ts(2025, 1, 18, 12, 0, 0);
        let ldn = session_status(
            SessionId::London,
            &SessionConfig::default_for(SessionId::London),
            sat,
        );
        assert!(!ldn.is_open);
        assert_eq!(ldn.countdown_secs, 44 * 3_600);
        assert_eq!(ldn.formatted_countdown, "1d 20:00:00");
    }

    #[test]
    fn london_ny_overlap_detection() {
        // Winter: London closes 16:30 UTC, NY opens 14:30 UTC.
        assert!(!is_london_ny_overlap(ts(2025, 1, 15, 14, 29, 59)));
        assert!(is_london_ny_overlap(ts(2025, 1, 15, 14, 30, 0)));
        assert!(is_london_ny_overlap(ts(2025, 1, 15, 16, 29, 59)));
        assert!(!is_london_ny_overlap(ts(2025, 1, 15, 16, 30, 0)));

        // Summer: London closes 15:30 UTC, NY opens 13:30 UTC.
        assert!(!is_london_ny_overlap(ts(2025, 7, 16, 13, 29, 59)));
        assert!(is_london_ny_overlap(ts(2025, 7, 16, 13, 30, 0)));
        assert!(!is_london_ny_overlap(ts(2025, 7, 16, 15, 30, 0)));

        // Weekend: never overlapping.
        assert!(!is_london_ny_overlap(ts(2025, 1, 18, 15, 0, 0)));
    }

    #[test]
    fn custom_open_override_changes_status_and_countdown() {
        // Wed 2025-01-15 09:00:00 UTC (09:00 GMT).
        // Override London open to 10:00 GMT -> closed, opens in 1h.
        let cfg = SessionConfig {
            enabled: true,
            custom_open_minutes: Some(10 * 60),
            custom_close_minutes: None,
        };
        let status = session_status(SessionId::London, &cfg, ts(2025, 1, 15, 9, 0, 0));
        assert!(!status.is_open);
        assert_eq!(status.countdown_secs, 3_600);
        assert_eq!(status.open_in_display_tz, "10:00");
        assert_eq!(status.close_in_display_tz, "16:30");
    }

    #[test]
    fn disabled_session_reports_not_open_during_market_hours() {
        // Wed 2025-01-15 15:00:00 UTC is normally inside London hours (08:00–16:30 GMT).
        let disabled = SessionConfig {
            enabled: false,
            custom_open_minutes: None,
            custom_close_minutes: None,
        };
        let status = session_status(SessionId::London, &disabled, ts(2025, 1, 15, 15, 0, 0));
        assert!(!status.is_open);
    }

    #[test]
    fn format_now_and_display_tz_conversion() {
        let now = ts(2025, 1, 15, 15, 5, 9);
        assert_eq!(format_now_in_tz(now, DisplayTz::Utc), "15:05:09");
        assert_eq!(format_now_in_tz(now, DisplayTz::NewYork), "10:05:09");
        assert_eq!(format_now_in_tz(now, DisplayTz::Lagos), "16:05:09");
        assert_eq!(format_now_in_tz(now, DisplayTz::Berlin), "16:05:09");
        assert_eq!(format_now_in_tz(now, DisplayTz::Tokyo), "00:05:09");
        assert_eq!(DisplayTz::all().len(), 7);
    }

    #[test]
    fn dst_boundary_transitions() {
        // US 2025 DST starts 2025-03-09 07:00 UTC, ends 2025-11-02 06:00 UTC.
        assert!(!is_us_dst(ts(2025, 3, 9, 6, 59, 59)));
        assert!(is_us_dst(ts(2025, 3, 9, 7, 0, 0)));
        assert!(is_us_dst(ts(2025, 11, 2, 5, 59, 59)));
        assert!(!is_us_dst(ts(2025, 11, 2, 6, 0, 0)));

        // UK/EU 2025 DST starts 2025-03-30 01:00 UTC, ends 2025-10-26 01:00 UTC.
        assert!(!is_eu_uk_dst(ts(2025, 3, 30, 0, 59, 59)));
        assert!(is_eu_uk_dst(ts(2025, 3, 30, 1, 0, 0)));
        assert!(is_eu_uk_dst(ts(2025, 10, 26, 0, 59, 59)));
        assert!(!is_eu_uk_dst(ts(2025, 10, 26, 1, 0, 0)));
    }
}
