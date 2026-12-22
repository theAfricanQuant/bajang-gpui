//! Study registry, IB12 measurement, and summary math.
//! Parity target: bajang-replay `src/studies.js` + `src/empirical-ib.js`.

use serde::{Deserialize, Serialize};

pub const IB_BARS: usize = 12;
pub const BAR_MINUTES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    SingleUp,
    SingleDown,
    DoubleBreak,
    NoBreak,
    Excluded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    pub date: String,
    pub ib_high: Option<f64>,
    pub ib_low: Option<f64>,
    pub post_high: Option<f64>,
    pub post_low: Option<f64>,
    pub outcome: Outcome,
    pub reached_half_ib_ext: Option<bool>,
    pub excluded_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Study {
    pub study_key: String,
    pub instrument: String,
    pub session_name: String,
    pub timezone: String,
    pub cutoff_time: String,
    pub price_digits: u32,
    pub provenance_kind: &'static str,
    pub sessions: Vec<SessionRow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StudySummary {
    pub calendar_count: usize,
    pub eligible_count: usize,
    pub excluded_count: usize,
    pub numerator: usize,
    pub single_break_pct: i64,
    pub single_up_count: usize,
    pub single_up_pct: i64,
    pub single_down_count: usize,
    pub single_down_pct: i64,
    pub double_break_count: usize,
    pub double_break_pct: i64,
    pub no_break_count: usize,
    pub no_break_pct: i64,
    pub half_ib_ext_count: usize,
    pub half_ib_ext_pct: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IbMeasurement {
    pub ib_high: f64,
    pub ib_low: f64,
    pub post_high: f64,
    pub post_low: f64,
    pub outcome: Outcome,
    pub reached_half_ib_ext: bool,
}

#[derive(Debug)]
pub enum ResolvedStudy {
    Available {
        study_key: String,
        study: Study,
        summary: StudySummary,
    },
    Unavailable {
        study_key: String,
        reason: String,
    },
}

/// `market::setup::session::window` — parity with `makeStudyKey`.
pub fn make_study_key(market_id: &str, setup_id: &str, session_id: &str, window_id: &str) -> String {
    format!("{market_id}::{setup_id}::{session_id}::{window_id}")
}

/// Port of `measureIb12`: bars are (high, low) pairs in integer source price
/// units; the first 12 bars form the IB, later bars are the evaluation window.
pub fn measure_ib12(bars: &[(i64, i64)], price_digits: u32) -> IbMeasurement {
    if bars.len() < IB_BARS {
        // Not enough bars for a complete 12-bar initial balance: exclude instead of panicking.
        return IbMeasurement {
            ib_high: 0.0,
            ib_low: 0.0,
            post_high: 0.0,
            post_low: 0.0,
            outcome: Outcome::Excluded,
            reached_half_ib_ext: false,
        };
    }
    let ib_bars = &bars[..IB_BARS];
    let later_bars = &bars[IB_BARS..];
    let ib_high = ib_bars.iter().map(|b| b.0).max().unwrap_or(i64::MIN);
    let ib_low = ib_bars.iter().map(|b| b.1).min().unwrap_or(i64::MAX);
    let post_high = later_bars.iter().map(|b| b.0).max().unwrap_or(i64::MIN);
    let post_low = later_bars.iter().map(|b| b.1).min().unwrap_or(i64::MAX);
    let broke_up = post_high > ib_high;
    let broke_down = post_low < ib_low;
    let outcome = match (broke_up, broke_down) {
        (false, false) => Outcome::NoBreak,
        (true, false) => Outcome::SingleUp,
        (false, true) => Outcome::SingleDown,
        (true, true) => Outcome::DoubleBreak,
    };
    // Half-width comparison stays in integer source units so equality is exact.
    let width = (ib_high - ib_low) as i128;
    let reach = 2 * ((post_high - ib_high).max(ib_low - post_low) as i128);
    let reached_half_ib_ext = reach >= width;
    let scale = 10f64.powi(price_digits as i32);
    IbMeasurement {
        ib_high: ib_high as f64 / scale,
        ib_low: ib_low as f64 / scale,
        post_high: post_high as f64 / scale,
        post_low: post_low as f64 / scale,
        outcome,
        reached_half_ib_ext,
    }
}

/// Percentage with JS `Math.round(n / d * 100)` semantics; 0 when d == 0.
pub fn pct(n: usize, d: usize) -> i64 {
    if d == 0 {
        0
    } else {
        crate::validation::js_round((n as f64 / d as f64) * 100.0) as i64
    }
}

/// Pure aggregation over session rows — parity with `computeStudySummary`.
pub fn compute_study_summary(study: &Study) -> StudySummary {
    let calendar_count = study.sessions.len();
    let eligible: Vec<&SessionRow> = study.sessions.iter().filter(|r| r.outcome != Outcome::Excluded).collect();
    let eligible_count = eligible.len();
    let excluded_count = calendar_count - eligible_count;
    let count = |pred: fn(&SessionRow) -> bool| eligible.iter().filter(|r| pred(r)).count();
    let single_up_count = count(|r| r.outcome == Outcome::SingleUp);
    let single_down_count = count(|r| r.outcome == Outcome::SingleDown);
    let double_break_count = count(|r| r.outcome == Outcome::DoubleBreak);
    let no_break_count = count(|r| r.outcome == Outcome::NoBreak);
    let half_ib_ext_count = eligible.iter().filter(|r| r.reached_half_ib_ext == Some(true)).count();
    let numerator = single_up_count + single_down_count;
    StudySummary {
        calendar_count,
        eligible_count,
        excluded_count,
        numerator,
        single_break_pct: pct(numerator, eligible_count),
        single_up_count,
        single_up_pct: pct(single_up_count, eligible_count),
        single_down_count,
        single_down_pct: pct(single_down_count, eligible_count),
        double_break_count,
        double_break_pct: pct(double_break_count, eligible_count),
        no_break_count,
        no_break_pct: pct(no_break_count, eligible_count),
        half_ib_ext_count,
        half_ib_ext_pct: pct(half_ib_ext_count, eligible_count),
    }
}

/// Strict exact-key registry lookup; never substitutes another study.
pub fn resolve_study(market_id: &str, setup_id: &str, session_id: &str, window_id: &str) -> ResolvedStudy {
    let key = make_study_key(market_id, setup_id, session_id, window_id);
    let study = match key.as_str() {
        "XAUUSD::ib-12-5m::london-open::2026-06" => june_study(),
        "XAUUSD::ib-12-5m::london-open::2026-08" => august_london_study(),
        "XAUUSD::ib-12-5m::ny-open::2026-08" => august_new_york_study(),
        _ => {
            return ResolvedStudy::Unavailable {
                study_key: key,
                reason: "No study dataset exists for this exact Market, Setup, Session, and Observation Window combination. Bàjāng never substitutes another study's statistics."
                    .to_string(),
            };
        }
    };
    let summary = compute_study_summary(&study);
    ResolvedStudy::Available {
        study_key: key,
        study,
        summary,
    }
}

fn june_row(date: &str, ib_high: Option<f64>, ib_low: Option<f64>, outcome: Outcome, half: bool, reason: Option<&str>) -> SessionRow {
    SessionRow {
        date: date.into(),
        ib_high,
        ib_low,
        post_high: None,
        post_low: None,
        outcome,
        reached_half_ib_ext: Some(half),
        excluded_reason: reason.map(str::to_string),
    }
}

fn august_row(date: &str, ib: (f64, f64, f64, f64), outcome: Outcome, half: bool, reason: Option<&str>) -> SessionRow {
    SessionRow {
        date: date.into(),
        ib_high: Some(ib.0),
        ib_low: Some(ib.1),
        post_high: Some(ib.2),
        post_low: Some(ib.3),
        outcome,
        reached_half_ib_ext: Some(half),
        excluded_reason: reason.map(str::to_string),
    }
}

/// June 2026 illustrative fixture: 22 hand-checkable weekday rows, 2 excluded.
pub fn june_study() -> Study {
    Study {
        study_key: "XAUUSD::ib-12-5m::london-open::2026-06".into(),
        instrument: "XAUUSD".into(),
        session_name: "London Open".into(),
        timezone: "Europe/London".into(),
        cutoff_time: "11:00".into(),
        price_digits: 1,
        provenance_kind: "illustrative",
        sessions: vec![
            june_row("2026-06-01", Some(3324.4), Some(3316.4), Outcome::SingleUp, true, None),
            june_row("2026-06-02", Some(3331.0), Some(3322.6), Outcome::SingleDown, true, None),
            june_row("2026-06-03", Some(3319.8), Some(3311.0), Outcome::DoubleBreak, true, None),
            june_row("2026-06-04", Some(3327.5), Some(3320.5), Outcome::SingleUp, true, None),
            june_row("2026-06-05", Some(3336.2), Some(3327.0), Outcome::SingleDown, true, None),
            june_row("2026-06-08", Some(3329.0), Some(3321.4), Outcome::NoBreak, false, None),
            june_row("2026-06-09", Some(3334.6), Some(3325.2), Outcome::SingleUp, true, None),
            june_row("2026-06-10", Some(3342.1), Some(3333.5), Outcome::DoubleBreak, false, None),
            june_row("2026-06-11", None, None, Outcome::Excluded, false, Some("Missing 2 five-minute bars inside the 08:00–09:00 Europe/London IB window.")),
            june_row("2026-06-12", Some(3339.4), Some(3330.8), Outcome::SingleDown, true, None),
            june_row("2026-06-15", Some(3345.0), Some(3337.2), Outcome::SingleUp, true, None),
            june_row("2026-06-16", Some(3351.6), Some(3342.4), Outcome::SingleDown, false, None),
            june_row("2026-06-17", Some(3348.2), Some(3340.0), Outcome::DoubleBreak, true, None),
            june_row("2026-06-18", Some(3355.8), Some(3347.4), Outcome::SingleUp, true, None),
            june_row("2026-06-19", Some(3360.2), Some(3352.0), Outcome::SingleDown, true, None),
            june_row("2026-06-22", Some(3354.5), Some(3346.5), Outcome::SingleUp, false, None),
            june_row("2026-06-23", Some(3362.0), Some(3353.6), Outcome::DoubleBreak, true, None),
            june_row("2026-06-24", Some(3358.4), Some(3350.0), Outcome::Excluded, false, Some("Session feed stopped at 10:15 Europe/London before the 11:00 evaluation cutoff.")),
            june_row("2026-06-25", Some(3364.8), Some(3356.2), Outcome::SingleDown, true, None),
            june_row("2026-06-26", Some(3359.0), Some(3351.2), Outcome::NoBreak, false, None),
            june_row("2026-06-29", Some(3366.5), Some(3357.9), Outcome::SingleUp, true, None),
            june_row("2026-06-30", Some(3371.2), Some(3362.8), Outcome::DoubleBreak, false, None),
        ],
    }
}

/// August 2026 empirical London (measured session rows).
pub fn august_london_study() -> Study {
    Study {
        study_key: "XAUUSD::ib-12-5m::london-open::2026-08".into(),
        instrument: "XAUUSD".into(),
        session_name: "London".into(),
        timezone: "Europe/London".into(),
        cutoff_time: "17:00".into(),
        price_digits: 3,
        provenance_kind: "empirical",
        sessions: vec![
            august_row("2026-08-03", (4065.095, 4051.915, 4064.415, 4018.915), Outcome::SingleDown, true, None),
            august_row("2026-08-04", (4066.645, 4060.565, 4094.055, 4045.385), Outcome::DoubleBreak, true, None),
            august_row("2026-08-05", (4179.345, 4162.105, 4264.915, 4150.145), Outcome::DoubleBreak, true, None),
            august_row("2026-08-06", (4265.215, 4252.555, 4284.555, 4229.345), Outcome::DoubleBreak, true, None),
            august_row("2026-08-07", (4297.745, 4282.735, 4371.695, 4288.835), Outcome::SingleUp, true, None),
            august_row("2026-08-10", (4361.885, 4349.955, 4359.335, 4316.305), Outcome::SingleDown, true, None),
            august_row("2026-08-11", (4367.515, 4356.325, 4403.945, 4356.735), Outcome::SingleUp, true, None),
            august_row("2026-08-12", (4409.875, 4397.985, 4441.245, 4381.295), Outcome::DoubleBreak, true, None),
            august_row("2026-08-13", (4381.655, 4369.155, 4401.965, 4352.755), Outcome::DoubleBreak, true, None),
            august_row("2026-08-14", (4345.065, 4329.505, 4396.765, 4341.715), Outcome::SingleUp, true, None),
            august_row("2026-08-17", (4411.245, 4395.835, 4427.635, 4376.785), Outcome::DoubleBreak, true, None),
                        SessionRow {
                date: "2026-08-18".into(),
                ib_high: None,
                ib_low: None,
                post_high: None,
                post_low: None,
                outcome: Outcome::Excluded,
                reached_half_ib_ext: None,
                excluded_reason: Some("Source rejected this date under its complete-session checks. No bars or specific failure are listed for this date (expected 108 bars).".to_string()),
            },
            august_row("2026-08-19", (4363.115, 4347.295, 4498.235, 4350.985), Outcome::SingleUp, true, None),
            august_row("2026-08-20", (4494.125, 4483.315, 4540.795, 4450.365), Outcome::DoubleBreak, true, None),
            august_row("2026-08-21", (4568.025, 4558.215, 4615.135, 4559.045), Outcome::SingleUp, true, None),
            august_row("2026-08-24", (4654.305, 4629.945, 4680.655, 4628.615), Outcome::DoubleBreak, true, None),
            august_row("2026-08-25", (4643.575, 4629.545, 4659.145, 4604.815), Outcome::DoubleBreak, true, None),
            august_row("2026-08-26", (4639.135, 4626.255, 4633.265, 4582.785), Outcome::SingleDown, true, None),
            august_row("2026-08-27", (4605.635, 4593.285, 4611.205, 4564.225), Outcome::DoubleBreak, true, None),
            august_row("2026-08-28", (4614.195, 4596.345, 4630.835, 4523.835), Outcome::DoubleBreak, true, None),
            august_row("2026-08-31", (4448.095, 4434.885, 4463.855, 4415.575), Outcome::DoubleBreak, true, None),
        ],
    }
}

/// August 2026 empirical New York (measured session rows).
pub fn august_new_york_study() -> Study {
    Study {
        study_key: "XAUUSD::ib-12-5m::ny-open::2026-08".into(),
        instrument: "XAUUSD".into(),
        session_name: "New York".into(),
        timezone: "America/New_York".into(),
        cutoff_time: "17:00".into(),
        price_digits: 3,
        provenance_kind: "empirical",
        sessions: vec![
            august_row("2026-08-03", (4053.715, 4035.165, 4058.015, 4018.915), Outcome::DoubleBreak, true, None),
            august_row("2026-08-04", (4084.265, 4060.945, 4106.402, 4063.355), Outcome::SingleUp, true, None),
            august_row("2026-08-05", (4213.265, 4182.905, 4267.715, 4189.275), Outcome::SingleUp, true, None),
            august_row("2026-08-06", (4270.565, 4230.085, 4275.165, 4223.225), Outcome::DoubleBreak, false, None),
            august_row("2026-08-07", (4371.695, 4300.825, 4367.715, 4327.125), Outcome::NoBreak, false, None),
            august_row("2026-08-10", (4337.675, 4323.915, 4394.825, 4316.305), Outcome::DoubleBreak, true, None),
            august_row("2026-08-11", (4400.765, 4387.155, 4403.945, 4360.095), Outcome::DoubleBreak, true, None),
            august_row("2026-08-12", (4441.245, 4381.295, 4439.495, 4395.975), Outcome::NoBreak, false, None),
            august_row("2026-08-13", (4401.965, 4380.575, 4395.125, 4343.365), Outcome::SingleDown, true, None),
            august_row("2026-08-14", (4386.665, 4370.095, 4396.765, 4370.615), Outcome::SingleUp, true, None),
            august_row("2026-08-17", (4398.635, 4376.785, 4428.675, 4384.365), Outcome::SingleUp, true, None),
                        SessionRow {
                date: "2026-08-18".into(),
                ib_high: None,
                ib_low: None,
                post_high: None,
                post_low: None,
                outcome: Outcome::Excluded,
                reached_half_ib_ext: None,
                excluded_reason: Some("Source rejected this date under its complete-session checks. No bars or specific failure are listed for this date (expected 104 bars).".to_string()),
            },
            august_row("2026-08-19", (4463.845, 4367.645, 4524.135, 4441.825), Outcome::SingleUp, true, None),
            august_row("2026-08-20", (4484.235, 4450.935, 4540.795, 4469.135), Outcome::SingleUp, true, None),
            august_row("2026-08-21", (4588.995, 4563.255, 4631.935, 4573.235), Outcome::SingleUp, true, None),
            august_row("2026-08-24", (4677.885, 4645.085, 4680.655, 4624.875), Outcome::DoubleBreak, true, None),
            august_row("2026-08-25", (4643.975, 4620.265, 4668.805, 4604.815), Outcome::DoubleBreak, true, None),
            august_row("2026-08-26", (4632.665, 4597.865, 4633.265, 4582.785), Outcome::DoubleBreak, false, None),
            august_row("2026-08-27", (4600.585, 4579.625, 4617.935, 4564.225), Outcome::DoubleBreak, true, None),
            august_row("2026-08-28", (4605.355, 4588.865, 4630.835, 4445.205), Outcome::DoubleBreak, true, None),
            august_row("2026-08-31", (4457.305, 4433.615, 4455.595, 4415.575), Outcome::SingleDown, true, None),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(date: &str, ib_high: f64, ib_low: f64, post_high: f64, post_low: f64, outcome: Outcome, half: bool) -> SessionRow {
        SessionRow {
            date: date.into(),
            ib_high: Some(ib_high),
            ib_low: Some(ib_low),
            post_high: Some(post_high),
            post_low: Some(post_low),
            outcome,
            reached_half_ib_ext: Some(half),
            excluded_reason: None,
        }
    }

    #[test]
    fn june_fixture_summary_matches_js() {
        let study = june_study();
        assert_eq!(study.study_key, "XAUUSD::ib-12-5m::london-open::2026-06");
        assert_eq!(study.provenance_kind, "illustrative");
        assert_eq!(study.cutoff_time, "11:00");
        assert_eq!(study.price_digits, 1);

        let s = compute_study_summary(&study);
        assert_eq!(s.calendar_count, 22);
        assert_eq!(s.excluded_count, 2);
        assert_eq!(s.eligible_count, 20);
        assert_eq!(s.numerator, 13);
        assert_eq!(s.single_break_pct, 65);
        assert_eq!(s.single_up_count, 7);
        assert_eq!(s.single_down_count, 6);
        assert_eq!(s.single_up_count + s.single_down_count, s.numerator);
        assert_eq!(s.double_break_count, 5);
        assert_eq!(s.double_break_pct, 25);
        assert_eq!(s.no_break_count, 2);
        assert_eq!(s.no_break_pct, 10);
        assert_eq!(s.numerator + s.double_break_count + s.no_break_count, s.eligible_count);
        assert_eq!(s.half_ib_ext_count, 14);
        assert_eq!(s.half_ib_ext_pct, 70);
    }

    #[test]
    fn august_london_summary_matches_js() {
        let study = august_london_study();
        assert_eq!(study.study_key, "XAUUSD::ib-12-5m::london-open::2026-08");
        assert_eq!(study.provenance_kind, "empirical");
        assert_eq!(study.timezone, "Europe/London");
        assert_eq!(study.cutoff_time, "17:00");
        assert_eq!(study.price_digits, 3);
        assert_eq!(study.sessions.len(), 21);

        let s = compute_study_summary(&study);
        assert_eq!((s.calendar_count, s.eligible_count, s.excluded_count), (21, 20, 1));
        assert_eq!(s.numerator + s.double_break_count + s.no_break_count, s.eligible_count);
        // [singleUp, singleDown, doubleBreak, noBreak, halfIbExt]
        assert_eq!(
            [s.single_up_count, s.single_down_count, s.double_break_count, s.no_break_count, s.half_ib_ext_count],
            [5, 3, 12, 0, 20]
        );
        assert_eq!(s.numerator, 8); // 8/20 = 40%
        assert_eq!(s.single_break_pct, 40);

        let first = &study.sessions[0];
        assert_eq!(first.date, "2026-08-03");
        assert_eq!((first.ib_high.unwrap(), first.ib_low.unwrap(), first.post_high.unwrap(), first.post_low.unwrap()), (4065.095, 4051.915, 4064.415, 4018.915));
        assert_eq!(first.outcome, Outcome::SingleDown);

        let excluded: Vec<&SessionRow> = study.sessions.iter().filter(|r| r.outcome == Outcome::Excluded).collect();
        assert_eq!(excluded.len(), 1);
        assert_eq!(excluded[0].date, "2026-08-18");
        assert!(excluded[0].ib_high.is_none());
        assert!(excluded[0].reached_half_ib_ext.is_none());
        assert!(excluded[0].excluded_reason.as_deref().unwrap().contains("Source rejected"));
    }

    #[test]
    fn august_new_york_summary_matches_js() {
        let study = august_new_york_study();
        assert_eq!(study.study_key, "XAUUSD::ib-12-5m::ny-open::2026-08");
        assert_eq!(study.timezone, "America/New_York");
        assert_eq!(study.sessions.len(), 21);

        let s = compute_study_summary(&study);
        assert_eq!((s.calendar_count, s.eligible_count, s.excluded_count), (21, 20, 1));
        assert_eq!(
            [s.single_up_count, s.single_down_count, s.double_break_count, s.no_break_count, s.half_ib_ext_count],
            [7, 2, 9, 2, 16]
        );
        assert_eq!(s.numerator, 9); // 9/20 = 45%
        assert_eq!(s.single_break_pct, 45);
        assert_eq!(s.no_break_pct, 10);
        assert_eq!(s.half_ib_ext_pct, 80);

        let first = &study.sessions[0];
        assert_eq!((first.ib_high.unwrap(), first.ib_low.unwrap(), first.post_high.unwrap(), first.post_low.unwrap()), (4053.715, 4035.165, 4058.015, 4018.915));
        assert_eq!(first.outcome, Outcome::DoubleBreak);
    }

    #[test]
    fn fewer_than_twelve_bars_excludes_without_panicking() {
        let bars = vec![(4_100_000, 4_099_996); 5];
        let m = measure_ib12(&bars, 3);
        assert_eq!(m.outcome, Outcome::Excluded);
        assert!(!m.reached_half_ib_ext);

        let empty = measure_ib12(&[], 3);
        assert_eq!(empty.outcome, Outcome::Excluded);
    }

    #[test]
    fn measure_ib12_strict_breaks_and_inclusive_half_ext() {
        let ib: Vec<(i64, i64)> = (0..12).map(|_| (4_100_000, 4_099_996)).collect();
        // (bars after IB, outcome, reachedHalfIbExt)
        let full_cases = [
            (vec![(4_100_000, 4_099_996)], Outcome::NoBreak, false),
            (vec![(4_100_001, 4_099_996)], Outcome::SingleUp, false),
            (vec![(4_100_002, 4_099_996)], Outcome::SingleUp, true),
            (vec![(4_100_000, 4_099_994)], Outcome::SingleDown, true),
            (vec![(4_100_001, 4_099_995), (4_100_002, 4_099_996)], Outcome::DoubleBreak, true),
        ];
        for (after, outcome, half) in full_cases {
            let mut bars = ib.clone();
            bars.extend(after);
            let m = measure_ib12(&bars, 3);
            assert_eq!(m.ib_high, 4100.0);
            assert_eq!(m.ib_low, 4099.996);
            assert_eq!(m.outcome, outcome);
            assert_eq!(m.reached_half_ib_ext, half);
        }
    }

    #[test]
    fn resolve_study_never_falls_back() {
        let unsupported = [
            ("EURUSD", "ib-12-5m", "london-open", "2026-08"),
            ("NAS100", "ib-12-5m", "london-open", "2026-08"),
            ("XAUUSD", "ab-18-bar", "london-open", "2026-08"),
            ("XAUUSD", "ib-12-5m", "ny-open", "2026-06"),
            ("XAUUSD", "ib-12-5m", "london-open", "2026-05"),
            ("", "", "", ""),
        ];
        for (market, setup, session, window) in unsupported {
            let key = make_study_key(market, setup, session, window);
            match resolve_study(market, setup, session, window) {
                ResolvedStudy::Unavailable { reason, .. } => {
                    assert!(reason.to_lowercase().contains("never substitutes"), "unexpected reason: {reason}");
                }
                ResolvedStudy::Available { study_key, .. } => {
                    panic!("expected unavailable for {key} (got {study_key})");
                }
            }
        }
    }

    #[test]
    fn resolve_study_available_cases() {
        match resolve_study("XAUUSD", "ib-12-5m", "london-open", "2026-08") {
            ResolvedStudy::Available { study, summary, study_key } => {
                assert_eq!(study_key, "XAUUSD::ib-12-5m::london-open::2026-08");
                assert_eq!(study.instrument, "XAUUSD");
                assert_eq!(summary.single_break_pct, 40);
            }
            other => panic!("expected available, got {other:?}"),
        }
        match resolve_study("XAUUSD", "ib-12-5m", "london-open", "2026-06") {
            ResolvedStudy::Available { summary, .. } => assert_eq!(summary.single_break_pct, 65),
            other => panic!("expected available june, got {other:?}"),
        }
    }
}