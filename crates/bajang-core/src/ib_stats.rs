//! Pure multi-year initial balance statistics over UTC-timestamped bars.
use crate::indicators::OhlcvBar;
const DAY: i64 = 86_400;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbSession {
    Asian,
    London,
    NewYork,
}
impl IbSession {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Asian => "Asian",
            Self::London => "London",
            Self::NewYork => "New York",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbOutcome {
    NoBreak,
    SingleUp,
    SingleDown,
    DoubleBreak,
}
impl IbOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NoBreak => "No Break",
            Self::SingleUp => "Up Break",
            Self::SingleDown => "Down Break",
            Self::DoubleBreak => "Double Break",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BreakRule {
    #[default]
    ByClose,
    ByWick,
}
impl BreakRule {
    pub const ALL: &'static [Self] = &[Self::ByClose, Self::ByWick];

    pub fn label(self) -> &'static str {
        match self {
            Self::ByClose => "By Close",
            Self::ByWick => "By Wick",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbFormationOrder {
    /// IB low bar index < IB high bar index (low formed first, high last).
    LowFirst,
    /// IB high bar index < IB low bar index (high formed first, low last).
    HighFirst,
    /// IB high and IB low both occurred on the same bar.
    SameBarTie,
}
impl IbFormationOrder {
    pub fn label(self) -> &'static str {
        match self {
            Self::LowFirst => "Bullish IB",
            Self::HighFirst => "Bearish IB",
            Self::SameBarTie => "Same-Bar Tie",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::LowFirst => "Low First",
            Self::HighFirst => "High First",
            Self::SameBarTie => "Tie",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FormationOrderBucket {
    pub total: usize,
    pub single_up: usize,
    pub single_down: usize,
    pub double_break: usize,
    pub no_break: usize,
}
impl FormationOrderBucket {
    fn pct(count: usize, total: usize) -> f64 {
        if total == 0 {
            0.0
        } else {
            count as f64 * 100.0 / total as f64
        }
    }

    pub fn single_up_pct(self) -> f64 {
        Self::pct(self.single_up, self.total)
    }

    pub fn single_down_pct(self) -> f64 {
        Self::pct(self.single_down, self.total)
    }

    pub fn double_break_pct(self) -> f64 {
        Self::pct(self.double_break, self.total)
    }

    pub fn no_break_pct(self) -> f64 {
        Self::pct(self.no_break, self.total)
    }

    fn record(&mut self, outcome: IbOutcome) {
        self.total += 1;
        match outcome {
            IbOutcome::SingleUp => self.single_up += 1,
            IbOutcome::SingleDown => self.single_down += 1,
            IbOutcome::DoubleBreak => self.double_break += 1,
            IbOutcome::NoBreak => self.no_break += 1,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IbLatestSession {
    pub date_key: i64,
    pub formation_order: IbFormationOrder,
    pub ib_high: f64,
    pub ib_low: f64,
    pub ib_range: f64,
    pub outcome: IbOutcome,
}
#[derive(Debug, Clone, PartialEq)]
pub struct FormationOrderOutcomeStats {
    pub low_first: FormationOrderBucket,
    pub high_first: FormationOrderBucket,
    pub same_bar_tie: FormationOrderBucket,
    pub overall_total: usize,
    pub break_rule: BreakRule,
    pub first_date_key: Option<i64>,
    pub last_date_key: Option<i64>,
    pub latest: Option<IbLatestSession>,
    /// Up to 5 most recent filtered sessions in chronological order (oldest → newest).
    pub recent_sessions: Vec<IbLatestSession>,
}
impl Default for FormationOrderOutcomeStats {
    fn default() -> Self {
        Self {
            low_first: FormationOrderBucket::default(),
            high_first: FormationOrderBucket::default(),
            same_bar_tie: FormationOrderBucket::default(),
            overall_total: 0,
            break_rule: BreakRule::ByClose,
            first_date_key: None,
            last_date_key: None,
            latest: None,
            recent_sessions: Vec::new(),
        }
    }
}
/// Computes `IbFormationOrder` using the first occurrence of the IB high and IB low.
pub fn classify_formation_order(ib: &[OhlcvBar]) -> IbFormationOrder {
    let mut hi = f64::NEG_INFINITY;
    let mut lo = f64::INFINITY;
    let mut hi_idx = 0usize;
    let mut lo_idx = 0usize;
    for (idx, bar) in ib.iter().enumerate() {
        if bar.high > hi {
            hi = bar.high;
            hi_idx = idx;
        }
        if bar.low < lo {
            lo = bar.low;
            lo_idx = idx;
        }
    }
    if lo_idx < hi_idx {
        IbFormationOrder::LowFirst
    } else if hi_idx < lo_idx {
        IbFormationOrder::HighFirst
    } else {
        IbFormationOrder::SameBarTie
    }
}
pub fn format_date_key(date_key: i64) -> String {
    let (y, m, d) = civil_from_days(date_key);
    format!("{y:04}-{m:02}-{d:02}")
}
pub fn compute_formation_order_stats(
    report: &IbStatsReport,
    break_rule: BreakRule,
) -> FormationOrderOutcomeStats {
    let mut recent_sessions = report
        .days
        .iter()
        .take(5)
        .map(|d| IbLatestSession {
            date_key: d.date_key,
            formation_order: d.formation_order,
            ib_high: d.ib_high,
            ib_low: d.ib_low,
            ib_range: d.ib_range,
            outcome: d.outcome,
        })
        .collect::<Vec<_>>();
    recent_sessions.reverse();
    let mut out = FormationOrderOutcomeStats {
        break_rule,
        overall_total: report.days.len(),
        last_date_key: report.days.first().map(|d| d.date_key),
        first_date_key: report.days.last().map(|d| d.date_key),
        latest: report.days.first().map(|d| IbLatestSession {
            date_key: d.date_key,
            formation_order: d.formation_order,
            ib_high: d.ib_high,
            ib_low: d.ib_low,
            ib_range: d.ib_range,
            outcome: d.outcome,
        }),
        recent_sessions,
        ..Default::default()
    };
    for day in &report.days {
        let bucket = match day.formation_order {
            IbFormationOrder::LowFirst => &mut out.low_first,
            IbFormationOrder::HighFirst => &mut out.high_first,
            IbFormationOrder::SameBarTie => &mut out.same_bar_tie,
        };
        bucket.record(day.outcome);
    }
    out
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbColor {
    Green,
    Red,
    Doji,
}
impl IbColor {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Green => "Bullish",
            Self::Red => "Bearish",
            Self::Doji => "Doji",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IbColorBreakdown {
    pub total: usize,
    pub single_up: usize,
    pub single_down: usize,
    pub double_break: usize,
    pub no_break: usize,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IbByColorStats {
    pub green: IbColorBreakdown,
    pub red: IbColorBreakdown,
    pub doji: IbColorBreakdown,
}
pub fn compute_ib_by_color(report: &IbStatsReport) -> IbByColorStats {
    let mut out = IbByColorStats::default();
    for day in &report.days {
        let c = match day.color {
            IbColor::Green => &mut out.green,
            IbColor::Red => &mut out.red,
            IbColor::Doji => &mut out.doji,
        };
        c.total += 1;
        match day.outcome {
            IbOutcome::SingleUp => c.single_up += 1,
            IbOutcome::SingleDown => c.single_down += 1,
            IbOutcome::DoubleBreak => c.double_break += 1,
            IbOutcome::NoBreak => c.no_break += 1,
        }
    }
    out
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakSide {
    Up,
    Down,
}
#[derive(Debug, Clone, PartialEq)]
pub struct IbDayRow {
    pub date_key: i64,
    pub weekday: Weekday,
    pub ib_high: f64,
    pub ib_low: f64,
    pub ib_range: f64,
    pub outcome: IbOutcome,
    pub color: IbColor,
    pub formation_order: IbFormationOrder,
    pub first_break: Option<BreakSide>,
    pub ext_05x: bool,
    pub ext_10x: bool,
    pub ext_15x: bool,
    pub ext_20x: bool,
}
/// Post-break cumulative retest and extension counts for one
/// `(IbFormationOrder, BreakSide)` scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RetestExtensionBucket {
    pub total: usize,
    pub no_retest: usize,
    pub retest_100: usize,
    pub retest_75: usize,
    pub retest_50: usize,
    pub retest_25: usize,
    /// Post-break wick touch of the opposite IB edge (`low <= ib_low` on Up Break,
    /// `high >= ib_high` on Down Break).
    pub retest_opposite: usize,
    pub ext_05: usize,
    pub ext_10: usize,
    pub ext_15: usize,
    pub ext_20: usize,
}
impl RetestExtensionBucket {
    fn pct(count: usize, total: usize) -> f64 {
        if total == 0 {
            0.0
        } else {
            count as f64 * 100.0 / total as f64
        }
    }

    pub fn no_retest_pct(self) -> f64 {
        Self::pct(self.no_retest, self.total)
    }

    pub fn retest_100_pct(self) -> f64 {
        Self::pct(self.retest_100, self.total)
    }

    pub fn retest_75_pct(self) -> f64 {
        Self::pct(self.retest_75, self.total)
    }

    pub fn retest_50_pct(self) -> f64 {
        Self::pct(self.retest_50, self.total)
    }

    pub fn retest_25_pct(self) -> f64 {
        Self::pct(self.retest_25, self.total)
    }

    pub fn retest_opposite_pct(self) -> f64 {
        Self::pct(self.retest_opposite, self.total)
    }

    pub fn ext_05_pct(self) -> f64 {
        Self::pct(self.ext_05, self.total)
    }

    pub fn ext_10_pct(self) -> f64 {
        Self::pct(self.ext_10, self.total)
    }

    pub fn ext_15_pct(self) -> f64 {
        Self::pct(self.ext_15, self.total)
    }

    pub fn ext_20_pct(self) -> f64 {
        Self::pct(self.ext_20, self.total)
    }
}
/// IB Report #2: strictly causal post-break retest and extension statistics
/// keyed by `(IbFormationOrder, BreakSide)`.
#[derive(Debug, Clone, PartialEq)]
pub struct IbRetestExtensionReport {
    pub bullish_up: RetestExtensionBucket,
    pub bearish_down: RetestExtensionBucket,
    pub bearish_up: RetestExtensionBucket,
    pub bullish_down: RetestExtensionBucket,
    pub overall_total: usize,
    pub break_rule: BreakRule,
    pub first_date_key: Option<i64>,
    pub last_date_key: Option<i64>,
}
impl Default for IbRetestExtensionReport {
    fn default() -> Self {
        Self {
            bullish_up: RetestExtensionBucket::default(),
            bearish_down: RetestExtensionBucket::default(),
            bearish_up: RetestExtensionBucket::default(),
            bullish_down: RetestExtensionBucket::default(),
            overall_total: 0,
            break_rule: BreakRule::ByClose,
            first_date_key: None,
            last_date_key: None,
        }
    }
}
impl IbRetestExtensionReport {
    /// Returns the bucket for `(formation_order, first_break)`.
    pub fn bucket(
        &self,
        formation_order: IbFormationOrder,
        first_break: BreakSide,
    ) -> RetestExtensionBucket {
        match (formation_order, first_break) {
            (IbFormationOrder::LowFirst, BreakSide::Up) => self.bullish_up,
            (IbFormationOrder::HighFirst, BreakSide::Down) => self.bearish_down,
            (IbFormationOrder::HighFirst, BreakSide::Up) => self.bearish_up,
            (IbFormationOrder::LowFirst, BreakSide::Down) => self.bullish_down,
            (IbFormationOrder::SameBarTie, _) => RetestExtensionBucket::default(),
        }
    }
}
/// Computes IB Report #2 (post-break retest and extension probabilities) using
/// only bars strictly after the first break bar (`post[break_idx + 1..]`).
pub fn compute_ib_retest_extension_report_for_weekdays(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    break_rule: BreakRule,
    weekdays: &[bool; 5],
) -> IbRetestExtensionReport {
    let mut rows = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|b| b.timestamp);
    let n = ib_bars.clamp(1, 25);
    let (start, end) = match session {
        IbSession::Asian => (0, 9 * 3600),
        IbSession::London => (8 * 3600, 16 * 3600 + 1800),
        IbSession::NewYork => (9 * 3600 + 1800, 16 * 3600),
    };
    let mut out = IbRetestExtensionReport {
        break_rule,
        ..Default::default()
    };
    let mut i = 0;
    while i < rows.len() {
        let (d, t, _) = local_day(rows[i].timestamp, session);
        if t < start || t >= end {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && local_day(rows[j].timestamp, session).0 == d {
            j += 1;
        }
        let selected = &rows[i..j];
        let ib = selected
            .iter()
            .filter(|b| {
                let t = local_day(b.timestamp, session).1;
                t >= start && t < end
            })
            .take(n)
            .copied()
            .collect::<Vec<_>>();
        if ib.len() == n {
            if let Some(day_weekday) = wd(d) {
                if weekdays[weekday_index(day_weekday)] {
                    let hi = ib.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
                    let lo = ib.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
                    let range = hi - lo;
                    let formation_order = classify_formation_order(&ib);
                    if range.is_finite()
                        && range > 0.0
                        && formation_order != IbFormationOrder::SameBarTie
                    {
                        let ib_end_t = local_day(ib[n - 1].timestamp, session).1;
                        let post = selected
                            .iter()
                            .filter(|b| {
                                let t = local_day(b.timestamp, session).1;
                                t > ib_end_t && t < end
                            })
                            .collect::<Vec<_>>();
                        let first_break = post.iter().enumerate().find_map(|(idx, b)| {
                            let side = match break_rule {
                                BreakRule::ByClose => {
                                    if b.close > hi {
                                        Some(BreakSide::Up)
                                    } else if b.close < lo {
                                        Some(BreakSide::Down)
                                    } else {
                                        None
                                    }
                                }
                                BreakRule::ByWick => {
                                    if b.high > hi {
                                        Some(BreakSide::Up)
                                    } else if b.low < lo {
                                        Some(BreakSide::Down)
                                    } else {
                                        None
                                    }
                                }
                            };
                            side.map(|s| (idx, s))
                        });
                        if let Some((break_idx, side)) = first_break {
                            let after_break = &post[break_idx + 1..];
                            let bucket = match (formation_order, side) {
                                (IbFormationOrder::LowFirst, BreakSide::Up) => &mut out.bullish_up,
                                (IbFormationOrder::HighFirst, BreakSide::Down) => {
                                    &mut out.bearish_down
                                }
                                (IbFormationOrder::HighFirst, BreakSide::Up) => {
                                    &mut out.bearish_up
                                }
                                (IbFormationOrder::LowFirst, BreakSide::Down) => {
                                    &mut out.bullish_down
                                }
                                (IbFormationOrder::SameBarTie, _) => unreachable!(),
                            };
                            bucket.total += 1;
                            out.overall_total += 1;
                            out.first_date_key =
                                Some(out.first_date_key.map_or(d, |cur| cur.min(d)));
                            out.last_date_key = Some(out.last_date_key.map_or(d, |cur| cur.max(d)));

                            match side {
                                BreakSide::Up => {
                                    let hit_100 = after_break.iter().any(|b| b.low <= hi);
                                    let hit_75 =
                                        after_break.iter().any(|b| b.low <= lo + 0.75 * range);
                                    let hit_50 =
                                        after_break.iter().any(|b| b.low <= lo + 0.50 * range);
                                    let hit_25 =
                                        after_break.iter().any(|b| b.low <= lo + 0.25 * range);
                                    let hit_opposite = after_break.iter().any(|b| b.low <= lo);
                                    if hit_100 {
                                        bucket.retest_100 += 1;
                                    } else {
                                        bucket.no_retest += 1;
                                    }
                                    bucket.retest_75 += hit_75 as usize;
                                    bucket.retest_50 += hit_50 as usize;
                                    bucket.retest_25 += hit_25 as usize;
                                    bucket.retest_opposite += hit_opposite as usize;
                                    bucket.ext_05 += after_break
                                        .iter()
                                        .any(|b| b.high >= hi + 0.5 * range)
                                        as usize;
                                    bucket.ext_10 += after_break
                                        .iter()
                                        .any(|b| b.high >= hi + 1.0 * range)
                                        as usize;
                                    bucket.ext_15 += after_break
                                        .iter()
                                        .any(|b| b.high >= hi + 1.5 * range)
                                        as usize;
                                    bucket.ext_20 += after_break
                                        .iter()
                                        .any(|b| b.high >= hi + 2.0 * range)
                                        as usize;
                                }
                                BreakSide::Down => {
                                    let hit_100 = after_break.iter().any(|b| b.high >= lo);
                                    let hit_75 =
                                        after_break.iter().any(|b| b.high >= hi - 0.75 * range);
                                    let hit_50 =
                                        after_break.iter().any(|b| b.high >= lo + 0.50 * range);
                                    let hit_25 =
                                        after_break.iter().any(|b| b.high >= hi - 0.25 * range);
                                    let hit_opposite = after_break.iter().any(|b| b.high >= hi);
                                    if hit_100 {
                                        bucket.retest_100 += 1;
                                    } else {
                                        bucket.no_retest += 1;
                                    }
                                    bucket.retest_75 += hit_75 as usize;
                                    bucket.retest_50 += hit_50 as usize;
                                    bucket.retest_25 += hit_25 as usize;
                                    bucket.retest_opposite += hit_opposite as usize;
                                    bucket.ext_05 += after_break
                                        .iter()
                                        .any(|b| b.low <= lo - 0.5 * range)
                                        as usize;
                                    bucket.ext_10 += after_break
                                        .iter()
                                        .any(|b| b.low <= lo - 1.0 * range)
                                        as usize;
                                    bucket.ext_15 += after_break
                                        .iter()
                                        .any(|b| b.low <= lo - 1.5 * range)
                                        as usize;
                                    bucket.ext_20 += after_break
                                        .iter()
                                        .any(|b| b.low <= lo - 2.0 * range)
                                        as usize;
                                }
                            }
                        }
                    }
                }
            }
        }
        i = j;
    }
    out
}
/// Ordered 0.5R cumulative extension levels for the IB Levels histogram.
/// Indices 0..8 are downside (`-4.0R..-0.5R`); indices 8..16 are upside (`+0.5R..+4.0R`).
pub const IB_LEVEL_MULTIPLIERS: [f64; 16] = [
    -4.0, -3.5, -3.0, -2.5, -2.0, -1.5, -1.0, -0.5, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0,
];

/// Conditional continuation counts for one opening-candle direction bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContinuationBucket {
    pub total: usize,
    pub continued: usize,
    pub reversed: usize,
    pub flat: usize,
}

impl ContinuationBucket {
    fn pct(count: usize, total: usize) -> f64 {
        if total == 0 {
            0.0
        } else {
            count as f64 * 100.0 / total as f64
        }
    }

    pub fn continued_pct(self) -> f64 {
        Self::pct(self.continued, self.total)
    }

    pub fn reversed_pct(self) -> f64 {
        Self::pct(self.reversed, self.total)
    }

    pub fn flat_pct(self) -> f64 {
        Self::pct(self.flat, self.total)
    }
}

/// Opening Candle Continuation report keyed by IB candle direction.
/// For `flat_open` (`ib_close == ib_open`) there is no opening direction to continue
/// or reverse, so all flat-open sessions are counted under `flat`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IbContinuationReport {
    pub bullish_open: ContinuationBucket,
    pub bearish_open: ContinuationBucket,
    pub flat_open: ContinuationBucket,
    pub overall_total: usize,
    pub first_date_key: Option<i64>,
    pub last_date_key: Option<i64>,
}

/// Computes Opening Candle Continuation stats using the selected IB window
/// as the opening candle and respecting the active `[Mon..Fri]` weekday mask.
pub fn compute_ib_continuation_report_for_weekdays(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekdays: &[bool; 5],
) -> IbContinuationReport {
    let mut rows = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|b| b.timestamp);
    let n = ib_bars.clamp(1, 25);
    let (start, end) = match session {
        IbSession::Asian => (0, 9 * 3600),
        IbSession::London => (8 * 3600, 16 * 3600 + 1800),
        IbSession::NewYork => (9 * 3600 + 1800, 16 * 3600),
    };
    let mut out = IbContinuationReport::default();
    let mut i = 0;
    while i < rows.len() {
        let (d, t, _) = local_day(rows[i].timestamp, session);
        if t < start || t >= end {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && local_day(rows[j].timestamp, session).0 == d {
            j += 1;
        }
        let session_bars = rows[i..j]
            .iter()
            .filter(|b| {
                let t = local_day(b.timestamp, session).1;
                t >= start && t < end
            })
            .copied()
            .collect::<Vec<_>>();
        if session_bars.len() >= n {
            if let Some(day_weekday) = wd(d) {
                if weekdays[weekday_index(day_weekday)] {
                    let ib_open = session_bars[0].open;
                    let ib_close = session_bars[n - 1].close;
                    let session_open = session_bars[0].open;
                    let session_close = session_bars[session_bars.len() - 1].close;

                    let (bucket, dir) = if ib_close > ib_open {
                        (&mut out.bullish_open, 1i8)
                    } else if ib_close < ib_open {
                        (&mut out.bearish_open, -1i8)
                    } else {
                        (&mut out.flat_open, 0i8)
                    };
                    bucket.total += 1;
                    if dir == 0 || session_close == session_open {
                        bucket.flat += 1;
                    } else if (dir > 0 && session_close > session_open)
                        || (dir < 0 && session_close < session_open)
                    {
                        bucket.continued += 1;
                    } else {
                        bucket.reversed += 1;
                    }

                    out.overall_total += 1;
                    out.first_date_key = Some(out.first_date_key.map_or(d, |cur| cur.min(d)));
                    out.last_date_key = Some(out.last_date_key.map_or(d, |cur| cur.max(d)));
                }
            }
        }
        i = j;
    }
    out
}

/// Cumulative hit count and percentage for one `0.5R` IB extension level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IbLevelHit {
    pub multiple: f64,
    pub count: usize,
    pub pct: f64,
}

/// Symmetric `-4.0R..+4.0R` post-IB extension histogram report.
#[derive(Debug, Clone, PartialEq)]
pub struct IbLevelsReport {
    pub total_sessions: usize,
    pub levels: [IbLevelHit; 16],
    pub first_date_key: Option<i64>,
    pub last_date_key: Option<i64>,
}

impl Default for IbLevelsReport {
    fn default() -> Self {
        Self {
            total_sessions: 0,
            levels: IB_LEVEL_MULTIPLIERS.map(|multiple| IbLevelHit {
                multiple,
                count: 0,
                pct: 0.0,
            }),
            first_date_key: None,
            last_date_key: None,
        }
    }
}

/// Computes cumulative post-IB extension hit rates across `-4.0R..+4.0R` in `0.5R` steps.
/// Scans strictly bars after the IB closes (`t > ib_end_t && t < end`) — zero look-ahead.
pub fn compute_ib_levels_report_for_weekdays(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekdays: &[bool; 5],
) -> IbLevelsReport {
    let mut rows = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|b| b.timestamp);
    let n = ib_bars.clamp(1, 25);
    let (start, end) = match session {
        IbSession::Asian => (0, 9 * 3600),
        IbSession::London => (8 * 3600, 16 * 3600 + 1800),
        IbSession::NewYork => (9 * 3600 + 1800, 16 * 3600),
    };
    let mut out = IbLevelsReport::default();
    let mut i = 0;
    while i < rows.len() {
        let (d, t, _) = local_day(rows[i].timestamp, session);
        if t < start || t >= end {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && local_day(rows[j].timestamp, session).0 == d {
            j += 1;
        }
        let selected = &rows[i..j];
        let ib = selected
            .iter()
            .filter(|b| {
                let t = local_day(b.timestamp, session).1;
                t >= start && t < end
            })
            .take(n)
            .copied()
            .collect::<Vec<_>>();
        if ib.len() == n {
            if let Some(day_weekday) = wd(d) {
                if weekdays[weekday_index(day_weekday)] {
                    let hi = ib.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
                    let lo = ib.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
                    let range = hi - lo;
                    if range.is_finite() && range > 0.0 {
                        let ib_end_t = local_day(ib[n - 1].timestamp, session).1;
                        let post = selected
                            .iter()
                            .filter(|b| {
                                let t = local_day(b.timestamp, session).1;
                                t > ib_end_t && t < end
                            })
                            .collect::<Vec<_>>();
                        out.total_sessions += 1;
                        out.first_date_key = Some(out.first_date_key.map_or(d, |cur| cur.min(d)));
                        out.last_date_key = Some(out.last_date_key.map_or(d, |cur| cur.max(d)));
                        for hit in &mut out.levels {
                            let touched = if hit.multiple < 0.0 {
                                let target = lo + hit.multiple * range;
                                post.iter().any(|b| b.low <= target)
                            } else {
                                let target = hi + hit.multiple * range;
                                post.iter().any(|b| b.high >= target)
                            };
                            if touched {
                                hit.count += 1;
                            }
                        }
                    }
                }
            }
        }
        i = j;
    }
    if out.total_sessions > 0 {
        for hit in &mut out.levels {
            hit.pct = hit.count as f64 * 100.0 / out.total_sessions as f64;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IbSizeBucket {
    Small,
    Medium,
    Large,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecisionCounts {
    pub count: usize,
    pub single_break_count: usize,
    pub double_break_count: usize,
    pub ext_10x_count: usize,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FirstBreakCounts {
    pub up_first_total: usize,
    pub up_first_held: usize,
    pub up_first_reversed: usize,
    pub down_first_total: usize,
    pub down_first_held: usize,
    pub down_first_reversed: usize,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriorDayCounts {
    pub next_total: usize,
    pub next_single: usize,
    pub next_double: usize,
    pub next_no_break: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub struct IbDecisionStats {
    pub small: DecisionCounts,
    pub medium: DecisionCounts,
    pub large: DecisionCounts,
    pub latest_bucket: Option<IbSizeBucket>,
    pub latest_percentile: Option<f64>,
    pub first_break: FirstBreakCounts,
    pub prior_no_break: PriorDayCounts,
    pub prior_single_up: PriorDayCounts,
    pub prior_single_down: PriorDayCounts,
    pub prior_double_break: PriorDayCounts,
    pub latest_prior_outcome: Option<IbOutcome>,
    pub weekdays: [(Weekday, DecisionCounts); 5],
}

pub fn compute_ib_decision_stats(
    all_days_report: &IbStatsReport,
    filtered_report: &IbStatsReport,
) -> IbDecisionStats {
    let mut ranges: Vec<f64> = all_days_report
        .days
        .iter()
        .map(|d| d.ib_range)
        .filter(|v| v.is_finite() && *v > 0.)
        .collect();
    ranges.sort_by(f64::total_cmp);
    let quantile = |p: f64| {
        if ranges.is_empty() {
            0.
        } else {
            ranges[((ranges.len() - 1) as f64 * p).round() as usize]
        }
    };
    let (q1, q2) = (quantile(1. / 3.), quantile(2. / 3.));
    let mut out = IbDecisionStats {
        small: DecisionCounts::default(),
        medium: DecisionCounts::default(),
        large: DecisionCounts::default(),
        latest_bucket: None,
        latest_percentile: None,
        first_break: FirstBreakCounts::default(),
        prior_no_break: PriorDayCounts::default(),
        prior_single_up: PriorDayCounts::default(),
        prior_single_down: PriorDayCounts::default(),
        prior_double_break: PriorDayCounts::default(),
        latest_prior_outcome: None,
        weekdays: [
            (Weekday::Mon, DecisionCounts::default()),
            (Weekday::Tue, DecisionCounts::default()),
            (Weekday::Wed, DecisionCounts::default()),
            (Weekday::Thu, DecisionCounts::default()),
            (Weekday::Fri, DecisionCounts::default()),
        ],
    };
    let bump = |c: &mut DecisionCounts, d: &IbDayRow| {
        c.count += 1;
        c.single_break_count +=
            matches!(d.outcome, IbOutcome::SingleUp | IbOutcome::SingleDown) as usize;
        c.double_break_count += matches!(d.outcome, IbOutcome::DoubleBreak) as usize;
        c.ext_10x_count += d.ext_10x as usize;
    };
    for d in &filtered_report.days {
        let b = if d.ib_range <= q1 {
            IbSizeBucket::Small
        } else if d.ib_range <= q2 {
            IbSizeBucket::Medium
        } else {
            IbSizeBucket::Large
        };
        match b {
            IbSizeBucket::Small => bump(&mut out.small, d),
            IbSizeBucket::Medium => bump(&mut out.medium, d),
            IbSizeBucket::Large => bump(&mut out.large, d),
        }
    }
    for d in &all_days_report.days {
        let idx = match d.weekday {
            Weekday::Mon => 0,
            Weekday::Tue => 1,
            Weekday::Wed => 2,
            Weekday::Thu => 3,
            Weekday::Fri => 4,
        };
        bump(&mut out.weekdays[idx].1, d);
    }
    if let Some(latest) = all_days_report.days.first() {
        if !ranges.is_empty() {
            out.latest_bucket = Some(if latest.ib_range <= q1 {
                IbSizeBucket::Small
            } else if latest.ib_range <= q2 {
                IbSizeBucket::Medium
            } else {
                IbSizeBucket::Large
            });
            out.latest_percentile = Some(
                ranges.partition_point(|v| *v <= latest.ib_range) as f64 * 100.
                    / ranges.len() as f64,
            );
        }
    }
    for d in &filtered_report.days {
        match d.first_break {
            Some(BreakSide::Up) => {
                out.first_break.up_first_total += 1;
                out.first_break.up_first_held += matches!(d.outcome, IbOutcome::SingleUp) as usize;
                out.first_break.up_first_reversed +=
                    matches!(d.outcome, IbOutcome::DoubleBreak) as usize
            }
            Some(BreakSide::Down) => {
                out.first_break.down_first_total += 1;
                out.first_break.down_first_held +=
                    matches!(d.outcome, IbOutcome::SingleDown) as usize;
                out.first_break.down_first_reversed +=
                    matches!(d.outcome, IbOutcome::DoubleBreak) as usize
            }
            None => {}
        }
    }
    // days are newest first; traverse oldest to newest for prior -> next transitions.
    let mut chronological = all_days_report.days.iter().collect::<Vec<_>>();
    chronological.reverse();
    for pair in chronological.windows(2) {
        let prior = pair[0].outcome;
        let next = pair[1].outcome;
        let c = match prior {
            IbOutcome::NoBreak => &mut out.prior_no_break,
            IbOutcome::SingleUp => &mut out.prior_single_up,
            IbOutcome::SingleDown => &mut out.prior_single_down,
            IbOutcome::DoubleBreak => &mut out.prior_double_break,
        };
        c.next_total += 1;
        c.next_single += matches!(next, IbOutcome::SingleUp | IbOutcome::SingleDown) as usize;
        c.next_double += matches!(next, IbOutcome::DoubleBreak) as usize;
        c.next_no_break += matches!(next, IbOutcome::NoBreak) as usize;
    }
    out.latest_prior_outcome = all_days_report.days.first().map(|d| d.outcome);
    out
}
#[derive(Debug, Clone, PartialEq)]
pub struct IbStatsReport {
    pub total_days: usize,
    pub single_up: usize,
    pub single_down: usize,
    pub double_break: usize,
    pub no_break: usize,
    pub ext_05x_hits: usize,
    pub ext_10x_hits: usize,
    pub ext_15x_hits: usize,
    pub ext_20x_hits: usize,
    pub avg_ib_range: f64,
    pub days: Vec<IbDayRow>,
}
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}
fn wd(day: i64) -> Option<Weekday> {
    match (day + 4).rem_euclid(7) {
        1 => Some(Weekday::Mon),
        2 => Some(Weekday::Tue),
        3 => Some(Weekday::Wed),
        4 => Some(Weekday::Thu),
        5 => Some(Weekday::Fri),
        _ => None,
    }
}
fn nth_sunday(y: i64, m: i64, n: i64) -> i64 {
    let first = 1 + (7 - (days_from_civil(y, m, 1) + 4).rem_euclid(7)) % 7;
    first + 7 * (n - 1)
}
fn last_sunday(y: i64, m: i64) -> i64 {
    let next = if m == 12 {
        days_from_civil(y + 1, 1, 1)
    } else {
        days_from_civil(y, m + 1, 1)
    };
    let day = next - 1;
    day - (day + 4).rem_euclid(7)
}
fn dst(ts: i64, uk: bool) -> bool {
    let (y, _, _) = civil_from_days(ts.div_euclid(DAY));
    if uk {
        ts >= last_sunday(y, 3) * DAY + 3600 && ts < last_sunday(y, 10) * DAY + 3600
    } else {
        ts >= days_from_civil(y, 3, nth_sunday(y, 3, 2)) * DAY + 7 * 3600
            && ts < days_from_civil(y, 11, nth_sunday(y, 11, 1)) * DAY + 6 * 3600
    }
}
fn local_day(ts: i64, s: IbSession) -> (i64, i64, i64) {
    let off = match s {
        IbSession::Asian => 0,
        IbSession::London => {
            if dst(ts, true) {
                3600
            } else {
                0
            }
        }
        IbSession::NewYork => {
            if dst(ts, false) {
                -4 * 3600
            } else {
                -5 * 3600
            }
        }
    };
    let d = (ts + off).div_euclid(DAY);
    (d, ts + off - d * DAY, off)
}
impl IbStatsReport {
    fn empty() -> Self {
        Self {
            total_days: 0,
            single_up: 0,
            single_down: 0,
            double_break: 0,
            no_break: 0,
            ext_05x_hits: 0,
            ext_10x_hits: 0,
            ext_15x_hits: 0,
            ext_20x_hits: 0,
            avg_ib_range: 0.0,
            days: Vec::new(),
        }
    }
}
pub fn compute_ib_stats(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekday: Option<Weekday>,
) -> IbStatsReport {
    compute_ib_stats_inner(bars, session, ib_bars, weekday, None, BreakRule::ByClose)
}

/// Computes IB statistics using the selected [`BreakRule`] (`ByClose` or `ByWick`).
pub fn compute_ib_stats_with_rule(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekday: Option<Weekday>,
    break_rule: BreakRule,
) -> IbStatsReport {
    compute_ib_stats_inner(bars, session, ib_bars, weekday, None, break_rule)
}

/// Returns the 0-based index (`0 = Mon .. 4 = Fri`) for a trading [`Weekday`].
pub fn weekday_index(weekday: Weekday) -> usize {
    match weekday {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
    }
}

/// Computes IB Report #1 (formation order → outcome breakdown) directly over UTC bars.
pub fn compute_ib_formation_report(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    break_rule: BreakRule,
) -> FormationOrderOutcomeStats {
    let report = compute_ib_stats_with_rule(bars, session, ib_bars, None, break_rule);
    compute_formation_order_stats(&report, break_rule)
}

/// Computes IB Report #1 (formation order → outcome breakdown) filtered by an
/// active `[Mon, Tue, Wed, Thu, Fri]` weekday mask.
pub fn compute_ib_formation_report_for_weekdays(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    break_rule: BreakRule,
    weekdays: &[bool; 5],
) -> FormationOrderOutcomeStats {
    let mut report = compute_ib_stats_with_rule(bars, session, ib_bars, None, break_rule);
    report.days.retain(|d| weekdays[weekday_index(d.weekday)]);
    report.total_days = report.days.len();
    compute_formation_order_stats(&report, break_rule)
}

/// Computes IB outcomes against optional NY-day keyed symmetric stretch values.
/// Days without a value are omitted, which lets callers cleanly skip preset warmup.
pub fn compute_ib_stats_with_stretch(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekday: Option<Weekday>,
    stretches: &[(i64, f64)],
) -> IbStatsReport {
    compute_ib_stats_inner(
        bars,
        session,
        ib_bars,
        weekday,
        Some(stretches),
        BreakRule::ByClose,
    )
}

fn compute_ib_stats_inner(
    bars: &[OhlcvBar],
    session: IbSession,
    ib_bars: usize,
    weekday: Option<Weekday>,
    stretches: Option<&[(i64, f64)]>,
    break_rule: BreakRule,
) -> IbStatsReport {
    let mut rows = bars
        .iter()
        .copied()
        .filter(|b| {
            b.open.is_finite() && b.high.is_finite() && b.low.is_finite() && b.close.is_finite()
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|b| b.timestamp);
    let n = ib_bars.clamp(1, 25);
    let (start, end) = match session {
        IbSession::Asian => (0, 9 * 3600),
        IbSession::London => (8 * 3600, 16 * 3600 + 1800),
        IbSession::NewYork => (9 * 3600 + 1800, 16 * 3600),
    };
    let mut days = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let (d, t, _) = local_day(rows[i].timestamp, session);
        if t < start || t >= end {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < rows.len() && local_day(rows[j].timestamp, session).0 == d {
            j += 1
        }
        let selected = &rows[i..j];
        let ib = selected
            .iter()
            .filter(|b| {
                let t = local_day(b.timestamp, session).1;
                t >= start && t < end
            })
            .take(n)
            .copied()
            .collect::<Vec<_>>();
        if ib.len() == n {
            let hi = ib.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max);
            let lo = ib.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
            let range = hi - lo;
            if range.is_finite() && range > 0.0 {
                let stretch = match stretches {
                    Some(values) => match values.iter().find(|(key, _)| *key == d) {
                        Some((_, value)) if value.is_finite() && *value >= 0.0 => *value,
                        _ => {
                            i = j;
                            continue;
                        }
                    },
                    None => 0.0,
                };
                let trigger_high = hi + stretch;
                let trigger_low = lo - stretch;
                let post = selected
                    .iter()
                    .filter(|b| {
                        let t = local_day(b.timestamp, session).1;
                        t > local_day(ib[n - 1].timestamp, session).1 && t < end
                    })
                    .collect::<Vec<_>>();
                let (up, down, first_break) = match break_rule {
                    BreakRule::ByClose => {
                        let up = post.iter().any(|b| b.close > trigger_high);
                        let down = post.iter().any(|b| b.close < trigger_low);
                        let first = post.iter().find_map(|b| {
                            if b.close > trigger_high {
                                Some(BreakSide::Up)
                            } else if b.close < trigger_low {
                                Some(BreakSide::Down)
                            } else {
                                None
                            }
                        });
                        (up, down, first)
                    }
                    BreakRule::ByWick => {
                        let up = post.iter().any(|b| b.high > trigger_high);
                        let down = post.iter().any(|b| b.low < trigger_low);
                        let first = post.iter().find_map(|b| {
                            if b.high > trigger_high {
                                Some(BreakSide::Up)
                            } else if b.low < trigger_low {
                                Some(BreakSide::Down)
                            } else {
                                None
                            }
                        });
                        (up, down, first)
                    }
                };
                let outcome = match (up, down) {
                    (false, false) => IbOutcome::NoBreak,
                    (true, false) => IbOutcome::SingleUp,
                    (false, true) => IbOutcome::SingleDown,
                    _ => IbOutcome::DoubleBreak,
                };
                let formation_order = classify_formation_order(&ib);
                let ext = |k: f64| {
                    post.iter()
                        .any(|b| b.high >= hi + k * range || b.low <= lo - k * range)
                };
                if let Some(day_weekday) = wd(d) {
                    if weekday.is_none_or(|w| w == day_weekday) {
                        days.push(IbDayRow {
                            date_key: d,
                            weekday: day_weekday,
                            ib_high: hi,
                            ib_low: lo,
                            ib_range: range,
                            outcome,
                            color: if ib[n - 1].close > ib[0].open {
                                IbColor::Green
                            } else if ib[n - 1].close < ib[0].open {
                                IbColor::Red
                            } else {
                                IbColor::Doji
                            },
                            formation_order,
                            first_break,
                            ext_05x: ext(0.5),
                            ext_10x: ext(1.),
                            ext_15x: ext(1.5),
                            ext_20x: ext(2.),
                        });
                    }
                }
            }
        }
        i = j;
    }
    days.sort_by_key(|r| std::cmp::Reverse(r.date_key));
    let mut out = IbStatsReport::empty();
    out.total_days = days.len();
    for r in &days {
        match r.outcome {
            IbOutcome::NoBreak => out.no_break += 1,
            IbOutcome::SingleUp => out.single_up += 1,
            IbOutcome::SingleDown => out.single_down += 1,
            IbOutcome::DoubleBreak => out.double_break += 1,
        }
        out.ext_05x_hits += r.ext_05x as usize;
        out.ext_10x_hits += r.ext_10x as usize;
        out.ext_15x_hits += r.ext_15x as usize;
        out.ext_20x_hits += r.ext_20x as usize;
        out.avg_ib_range += r.ib_range;
    }
    if out.total_days > 0 {
        out.avg_ib_range /= out.total_days as f64
    }
    out.days = days;
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    fn ts(y: i64, m: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * 3600 + mi * 60
    }
    fn b(t: i64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: t,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: 0.,
        }
    }
    fn day(after: &[(i64, f64, f64, f64)]) -> Vec<OhlcvBar> {
        let mut v = vec![
            b(ts(2026, 1, 5, 14, 30), 11., 9., 10.),
            b(ts(2026, 1, 5, 14, 35), 11., 9., 10.),
        ];
        for &(m, h, l, c) in after {
            v.push(b(ts(2026, 1, 5, 14, m), h, l, c));
        }
        v
    }

    #[test]
    fn stretched_ib_thresholds_expand_symmetrically_and_skip_missing_warmup() {
        let bars = day(&[(40, 11.1, 9.5, 11.1)]);
        let plain = compute_ib_stats(&bars, IbSession::NewYork, 2, None);
        let stretched = compute_ib_stats_with_stretch(
            &bars,
            IbSession::NewYork,
            2,
            None,
            &[(days_from_civil(2026, 1, 5), 0.25)],
        );
        let missing = compute_ib_stats_with_stretch(&bars, IbSession::NewYork, 2, None, &[]);
        assert_eq!(plain.single_up, 1);
        assert_eq!(stretched.no_break, 1);
        assert_eq!(missing.total_days, 0);
        assert_eq!(crate::stretch::apply_stretch_to_ib(11.0, 9.0, 0.25), (11.25, 8.75));
    }
    #[test]
    fn empty() {
        let r = compute_ib_stats(&[], IbSession::NewYork, 2, None);
        assert_eq!(r.total_days, 0);
        assert!(r.days.is_empty());
        assert_eq!(r.avg_ib_range, 0.);
    }
    #[test]
    fn outcomes_and_wicks() {
        let r = compute_ib_stats(&day(&[(40, 12., 8., 10.)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::NoBreak);
        let r = compute_ib_stats(&day(&[(40, 11.1, 9.5, 11.01)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::SingleUp);
        let r = compute_ib_stats(&day(&[(40, 10.5, 8.9, 8.99)]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].outcome, IbOutcome::SingleDown);
        let r = compute_ib_stats(
            &day(&[(40, 11.1, 9., 11.1), (45, 10., 8.9, 8.9)]),
            IbSession::NewYork,
            2,
            None,
        );
        assert_eq!(r.days[0].outcome, IbOutcome::DoubleBreak);
        assert_eq!(r.days[0].first_break, Some(BreakSide::Up));
        let r = compute_ib_stats(
            &day(&[(40, 10.5, 8.9, 8.99), (45, 11.1, 9., 11.1)]),
            IbSession::NewYork,
            2,
            None,
        );
        assert_eq!(r.days[0].first_break, Some(BreakSide::Down));
        let r = compute_ib_stats(&day(&[]), IbSession::NewYork, 2, None);
        assert_eq!(r.days[0].first_break, None);
    }
    #[test]
    fn asian_ib_starts_at_utc_midnight_and_detects_close_break() {
        let bars = vec![
            b(ts(2026, 1, 5, 0, 0), 11., 9., 10.),
            b(ts(2026, 1, 5, 0, 5), 11., 9., 10.),
            b(ts(2026, 1, 5, 0, 10), 12., 10., 11.5),
            b(ts(2026, 1, 5, 8, 55), 12., 10., 11.),
            b(ts(2026, 1, 5, 9, 0), 14., 8., 13.),
        ];
        let report = compute_ib_stats(&bars, IbSession::Asian, 2, None);
        assert_eq!(report.total_days, 1);
        assert_eq!(report.days[0].ib_high, 11.);
        assert_eq!(report.days[0].ib_low, 9.);
        assert_eq!(report.days[0].outcome, IbOutcome::SingleUp);
    }
    #[test]
    fn ib_color_labels_are_directional() {
        assert_eq!(IbColor::Green.label(), "Bullish");
        assert_eq!(IbColor::Red.label(), "Bearish");
        assert_eq!(IbColor::Doji.label(), "Doji");
    }

    #[test]
    fn ib_color_uses_first_open_and_last_close() {
        let make = |open, close| {
            let bars = vec![
                OhlcvBar {
                    timestamp: ts(2026, 1, 5, 14, 30),
                    open,
                    high: 12.,
                    low: 8.,
                    close: open,
                    volume: 0.,
                },
                OhlcvBar {
                    timestamp: ts(2026, 1, 5, 14, 35),
                    open: close,
                    high: 12.,
                    low: 8.,
                    close,
                    volume: 0.,
                },
            ];
            compute_ib_stats(&bars, IbSession::NewYork, 2, None).days[0].color
        };
        assert_eq!(make(10., 11.), IbColor::Green);
        assert_eq!(make(10., 9.), IbColor::Red);
        assert_eq!(make(10., 10.), IbColor::Doji);
    }
    #[test]
    fn ib_by_color_aggregates_outcomes_and_empty() {
        let empty = compute_ib_by_color(&report(vec![]));
        assert_eq!(empty, IbByColorStats::default());
        let mut green = dr(1, Weekday::Mon, 1., IbOutcome::SingleUp, None, false);
        green.color = IbColor::Green;
        let mut red = dr(2, Weekday::Tue, 1., IbOutcome::SingleDown, None, false);
        red.color = IbColor::Red;
        let mut red2 = dr(3, Weekday::Wed, 1., IbOutcome::DoubleBreak, None, false);
        red2.color = IbColor::Red;
        let mut doji = dr(4, Weekday::Thu, 1., IbOutcome::NoBreak, None, false);
        doji.color = IbColor::Doji;
        let stats = compute_ib_by_color(&report(vec![green, red, red2, doji]));
        assert_eq!(
            stats.green,
            IbColorBreakdown {
                total: 1,
                single_up: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            stats.red,
            IbColorBreakdown {
                total: 2,
                single_down: 1,
                double_break: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            stats.doji,
            IbColorBreakdown {
                total: 1,
                no_break: 1,
                ..Default::default()
            }
        );
    }
    fn report(days: Vec<IbDayRow>) -> IbStatsReport {
        IbStatsReport {
            total_days: days.len(),
            single_up: 0,
            single_down: 0,
            double_break: 0,
            no_break: 0,
            ext_05x_hits: 0,
            ext_10x_hits: 0,
            ext_15x_hits: 0,
            ext_20x_hits: 0,
            avg_ib_range: 0.,
            days,
        }
    }
    fn dr(
        date_key: i64,
        weekday: Weekday,
        range: f64,
        outcome: IbOutcome,
        first_break: Option<BreakSide>,
        ext_10x: bool,
    ) -> IbDayRow {
        IbDayRow {
            date_key,
            weekday,
            ib_high: range,
            ib_low: 0.,
            ib_range: range,
            outcome,
            color: IbColor::Green,
            formation_order: IbFormationOrder::SameBarTie,
            first_break,
            ext_05x: false,
            ext_10x,
            ext_15x: false,
            ext_20x: false,
        }
    }
    #[test]
    fn decision_stats_empty_single_and_equal_ranges_are_safe() {
        let empty = report(vec![]);
        let d = compute_ib_decision_stats(&empty, &empty);
        assert_eq!(d.latest_bucket, None);
        assert_eq!(d.small.count, 0);
        let one = report(vec![dr(
            3,
            Weekday::Wed,
            10.,
            IbOutcome::SingleUp,
            Some(BreakSide::Up),
            false,
        )]);
        let d = compute_ib_decision_stats(&one, &one);
        assert_eq!(d.latest_bucket, Some(IbSizeBucket::Small));
        assert_eq!(d.latest_percentile, Some(100.));
        let equal = report(vec![
            dr(3, Weekday::Wed, 10., IbOutcome::NoBreak, None, false),
            dr(2, Weekday::Tue, 10., IbOutcome::NoBreak, None, false),
        ]);
        let d = compute_ib_decision_stats(&equal, &equal);
        assert_eq!(d.small.count, 2);
        assert_eq!(d.medium.count, 0);
        assert_eq!(d.latest_bucket, Some(IbSizeBucket::Small));
    }
    #[test]
    fn decision_stats_hold_reversal_prior_order_and_weekdays() {
        // Most recent first: Wed Double, Tue NoBreak, Mon SingleUp, Fri Double.
        let all = report(vec![
            dr(
                4,
                Weekday::Wed,
                30.,
                IbOutcome::DoubleBreak,
                Some(BreakSide::Up),
                true,
            ),
            dr(3, Weekday::Tue, 20., IbOutcome::NoBreak, None, false),
            dr(
                2,
                Weekday::Mon,
                10.,
                IbOutcome::SingleUp,
                Some(BreakSide::Up),
                true,
            ),
            dr(
                1,
                Weekday::Fri,
                40.,
                IbOutcome::DoubleBreak,
                Some(BreakSide::Down),
                false,
            ),
        ]);
        let d = compute_ib_decision_stats(&all, &all);
        assert_eq!(
            (
                d.first_break.up_first_total,
                d.first_break.up_first_held,
                d.first_break.up_first_reversed
            ),
            (2, 1, 1)
        );
        assert_eq!(
            (
                d.first_break.down_first_total,
                d.first_break.down_first_held,
                d.first_break.down_first_reversed
            ),
            (1, 0, 1)
        );
        assert_eq!(d.prior_single_up.next_total, 1);
        assert_eq!(d.prior_single_up.next_double, 0);
        assert_eq!(d.prior_single_up.next_no_break, 1);
        assert_eq!(d.prior_no_break.next_double, 1);
        assert_eq!(d.latest_prior_outcome, Some(IbOutcome::DoubleBreak));
        assert_eq!(d.weekdays[0].1.count, 1);
        assert_eq!(d.weekdays[1].1.count, 1);
        assert_eq!(d.weekdays[2].1.count, 1);
        assert_eq!(d.weekdays[3].1.count, 0);
        assert_eq!(d.weekdays[4].1.double_break_count, 1);
        assert_eq!((d.small.count, d.medium.count, d.large.count), (2, 1, 1));
    }
    #[test]
    fn extensions() {
        let r = compute_ib_stats(
            &day(&[
                (40, 12.1, 9., 12.1),
                (45, 13., 9., 13.),
                (50, 14., 9., 14.),
                (55, 15., 9., 15.),
            ]),
            IbSession::NewYork,
            2,
            None,
        );
        let d = &r.days[0];
        assert!(d.ext_05x && d.ext_10x && d.ext_15x && d.ext_20x);
        assert_eq!(
            (
                r.ext_05x_hits,
                r.ext_10x_hits,
                r.ext_15x_hits,
                r.ext_20x_hits
            ),
            (1, 1, 1, 1)
        );
    }
    #[test]
    fn weekday_filter() {
        let mon = compute_ib_stats(&day(&[]), IbSession::NewYork, 2, Some(Weekday::Mon));
        assert_eq!(mon.total_days, 1);
        assert_eq!(
            compute_ib_stats(&day(&[]), IbSession::NewYork, 2, Some(Weekday::Tue)).total_days,
            0
        );
    }
    #[test]
    fn saturday_and_sunday_are_skipped() {
        let mut bars = Vec::new();
        for (day, hour) in [(10, 14), (11, 14)] {
            // 2026-01-10 Saturday, Jan 11 Sunday
            let start = ts(2026, 1, day, hour, 30);
            bars.extend([b(start, 11., 9., 10.), b(start + 300, 11., 9., 10.)]);
        }
        assert_eq!(
            compute_ib_stats(&bars, IbSession::NewYork, 2, None).total_days,
            0
        );
    }
    #[test]
    fn dst_session_starts() {
        for (session, month, hour) in [
            (IbSession::NewYork, 1, 14),
            (IbSession::NewYork, 7, 13),
            (IbSession::London, 1, 8),
            (IbSession::London, 7, 7),
        ] {
            let date = ts(
                2026,
                month,
                if month == 7 { 6 } else { 5 },
                hour,
                if session == IbSession::NewYork { 30 } else { 0 },
            );
            let r = compute_ib_stats(
                &[b(date, 11., 9., 10.), b(date + 300, 11., 9., 10.)],
                session,
                2,
                None,
            );
            assert_eq!(r.total_days, 1, "{session:?} {month}");
        }
    }

    #[test]
    fn formation_order_classifies_low_first_high_first_and_same_bar_tie() {
        // Low formed on bar 0, high formed on bar 1 -> LowFirst (Bullish IB)
        let low_first = [
            b(ts(2026, 1, 5, 14, 30), 10.5, 9.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 11.5, 9.5, 11.0),
        ];
        assert_eq!(
            classify_formation_order(&low_first),
            IbFormationOrder::LowFirst
        );
        assert_eq!(IbFormationOrder::LowFirst.label(), "Bullish IB");

        // High formed on bar 0, low formed on bar 1 -> HighFirst (Bearish IB)
        let high_first = [
            b(ts(2026, 1, 5, 14, 30), 11.5, 9.5, 10.0),
            b(ts(2026, 1, 5, 14, 35), 10.5, 8.5, 9.0),
        ];
        assert_eq!(
            classify_formation_order(&high_first),
            IbFormationOrder::HighFirst
        );
        assert_eq!(IbFormationOrder::HighFirst.label(), "Bearish IB");

        // Both extremes on bar 0 (even when repeated later) -> SameBarTie (first occurrence)
        let same_bar = [
            b(ts(2026, 1, 5, 14, 30), 12.0, 8.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 12.0, 8.0, 10.5),
        ];
        assert_eq!(
            classify_formation_order(&same_bar),
            IbFormationOrder::SameBarTie
        );

        // Low ties on bar 0 and bar 1 (first occurrence = 0), high on bar 2 -> LowFirst
        let tie_low_earlier = [
            b(ts(2026, 1, 5, 14, 30), 10.5, 8.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 10.8, 8.0, 10.2),
            b(ts(2026, 1, 5, 14, 40), 12.0, 9.0, 11.0),
        ];
        assert_eq!(
            classify_formation_order(&tie_low_earlier),
            IbFormationOrder::LowFirst
        );
    }

    #[test]
    fn formation_order_percentages_sum_to_100_and_empty_buckets_are_zero() {
        let empty = compute_ib_formation_report(&[], IbSession::NewYork, 2, BreakRule::ByClose);
        assert_eq!(empty.overall_total, 0);
        assert_eq!(empty.low_first.single_up_pct(), 0.0);
        assert_eq!(empty.high_first.single_down_pct(), 0.0);
        assert_eq!(empty.same_bar_tie.no_break_pct(), 0.0);
        assert!(empty.latest.is_none());

        // 4 LowFirst sessions covering all 4 outcomes (Mon..Thu 2026-01-05..08)
        let mut bars = Vec::new();
        let make_day = |d: i64, post: &[(i64, f64, f64, f64)]| {
            let mut v = vec![
                b(ts(2026, 1, d, 14, 30), 10.5, 9.0, 10.0),
                b(ts(2026, 1, d, 14, 35), 11.0, 9.5, 10.5),
            ];
            for &(m, h, l, c) in post {
                v.push(b(ts(2026, 1, d, 14, m), h, l, c));
            }
            v
        };
        bars.extend(make_day(5, &[(40, 12.0, 9.5, 11.5)])); // SingleUp
        bars.extend(make_day(6, &[(40, 10.5, 8.0, 8.5)])); // SingleDown
        bars.extend(make_day(
            7,
            &[(40, 12.0, 9.5, 11.5), (45, 10.5, 8.0, 8.5)],
        )); // DoubleBreak
        bars.extend(make_day(8, &[(40, 10.8, 9.2, 10.0)])); // NoBreak

        let stats = compute_ib_formation_report(&bars, IbSession::NewYork, 2, BreakRule::ByClose);
        assert_eq!(stats.overall_total, 4);
        assert_eq!(stats.low_first.total, 4);
        assert_eq!(stats.high_first.total, 0);
        assert_eq!(stats.same_bar_tie.total, 0);

        let sum = stats.low_first.single_up_pct()
            + stats.low_first.single_down_pct()
            + stats.low_first.double_break_pct()
            + stats.low_first.no_break_pct();
        assert!((sum - 100.0).abs() < 1e-9);
        assert_eq!(stats.high_first.single_up_pct(), 0.0);
        assert!(!stats.high_first.single_up_pct().is_nan());
        assert_eq!(stats.first_date_key, Some(days_from_civil(2026, 1, 5)));
        assert_eq!(stats.last_date_key, Some(days_from_civil(2026, 1, 8)));
        assert_eq!(
            stats.latest.map(|l| (l.formation_order, l.outcome)),
            Some((IbFormationOrder::LowFirst, IbOutcome::NoBreak))
        );
    }

    #[test]
    fn formation_order_by_close_vs_by_wick_differs_on_wick_breakout() {
        // Post bar wicks above IB high (11.5 > 11.0) and below IB low (8.5 < 9.0),
        // but closes inside the IB range (10.0).
        let bars = day(&[(40, 11.5, 8.5, 10.0)]);
        let by_close =
            compute_ib_formation_report(&bars, IbSession::NewYork, 2, BreakRule::ByClose);
        let by_wick = compute_ib_formation_report(&bars, IbSession::NewYork, 2, BreakRule::ByWick);
        assert_eq!(by_close.same_bar_tie.no_break, 1);
        assert_eq!(by_close.same_bar_tie.double_break, 0);
        assert_eq!(by_wick.same_bar_tie.no_break, 0);
        assert_eq!(by_wick.same_bar_tie.double_break, 1);
    }

    #[test]
    fn formation_order_weekday_mask_filters_sessions_and_updates_stats() {
        // 2026-01-05 Mon (LowFirst, SingleUp)
        // 2026-01-06 Tue (LowFirst, SingleDown)
        // 2026-01-07 Wed (HighFirst, DoubleBreak)
        let mut bars = Vec::new();
        bars.extend([
            b(ts(2026, 1, 5, 14, 30), 10.5, 9.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 11.0, 9.5, 10.5),
            b(ts(2026, 1, 5, 14, 40), 12.0, 9.5, 11.5),
        ]);
        bars.extend([
            b(ts(2026, 1, 6, 14, 30), 10.5, 9.0, 10.0),
            b(ts(2026, 1, 6, 14, 35), 11.0, 9.5, 10.5),
            b(ts(2026, 1, 6, 14, 40), 10.5, 8.0, 8.5),
        ]);
        bars.extend([
            b(ts(2026, 1, 7, 14, 30), 11.5, 9.5, 10.0),
            b(ts(2026, 1, 7, 14, 35), 10.5, 8.5, 9.0),
            b(ts(2026, 1, 7, 14, 40), 12.0, 9.5, 11.8),
            b(ts(2026, 1, 7, 14, 45), 10.5, 8.0, 8.2),
        ]);

        let all = compute_ib_formation_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        assert_eq!(all.overall_total, 3);
        assert_eq!(all.latest.map(|l| l.date_key), Some(days_from_civil(2026, 1, 7)));

        // Monday only
        let mon_only = compute_ib_formation_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true, false, false, false, false],
        );
        assert_eq!(mon_only.overall_total, 1);
        assert_eq!(mon_only.low_first.total, 1);
        assert_eq!(mon_only.low_first.single_up, 1);
        assert_eq!(mon_only.low_first.single_up_pct(), 100.0);
        assert_eq!(mon_only.high_first.total, 0);
        assert_eq!(mon_only.high_first.single_down_pct(), 0.0);
        assert!(!mon_only.high_first.single_down_pct().is_nan());
        assert_eq!(
            mon_only.latest.map(|l| (l.date_key, l.outcome)),
            Some((days_from_civil(2026, 1, 5), IbOutcome::SingleUp))
        );

        // No matching weekday (Friday)
        let fri_only = compute_ib_formation_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[false, false, false, false, true],
        );
        assert_eq!(fri_only.overall_total, 0);
        assert_eq!(fri_only.low_first.single_up_pct(), 0.0);
        assert!(!fri_only.low_first.single_up_pct().is_nan());
        assert!(fri_only.latest.is_none());
    }

    #[test]
    fn retest_extension_bullish_up_exact_counts_and_percentages() {
        // IB = [9.0, 11.0], range = 2.0, LowFirst (Bullish IB)
        // Quadrants: 100% = 11.0, 75% = 10.5, 50% = 10.0, 25% = 9.5
        // Extensions: +0.5R = 12.0, +1.0R = 13.0, +1.5R = 14.0, +2.0R = 15.0
        let mut bars = Vec::new();
        // Mon: breaks up on bar 14:40, after break hits 100% & 75% (low=10.5) and +0.5R & +1.0R (high=13.0)
        bars.extend([
            b(ts(2026, 1, 5, 14, 30), 10.2, 9.0, 9.8),
            b(ts(2026, 1, 5, 14, 35), 11.0, 9.6, 10.8),
            b(ts(2026, 1, 5, 14, 40), 11.4, 10.6, 11.3),
            b(ts(2026, 1, 5, 14, 45), 13.0, 10.5, 12.5),
        ]);
        // Tue: breaks up on bar 14:40, after break NO retest (low=11.1 > 11.0) and hits +0.5R..+2.0R (high=15.0)
        bars.extend([
            b(ts(2026, 1, 6, 14, 30), 10.2, 9.0, 9.8),
            b(ts(2026, 1, 6, 14, 35), 11.0, 9.6, 10.8),
            b(ts(2026, 1, 6, 14, 40), 11.4, 10.8, 11.3),
            b(ts(2026, 1, 6, 14, 45), 15.0, 11.1, 14.8),
        ]);
        // Wed: breaks up on bar 14:40, after break hits 100/75/50/25 (low=9.5) and NO extensions (high=11.8)
        bars.extend([
            b(ts(2026, 1, 7, 14, 30), 10.2, 9.0, 9.8),
            b(ts(2026, 1, 7, 14, 35), 11.0, 9.6, 10.8),
            b(ts(2026, 1, 7, 14, 40), 11.4, 10.8, 11.3),
            b(ts(2026, 1, 7, 14, 45), 11.8, 9.5, 10.0),
        ]);
        // Thu: breaks up on bar 14:40, after break hits 100/75/50 (low=10.0) and +0.5R (high=12.0)
        bars.extend([
            b(ts(2026, 1, 8, 14, 30), 10.2, 9.0, 9.8),
            b(ts(2026, 1, 8, 14, 35), 11.0, 9.6, 10.8),
            b(ts(2026, 1, 8, 14, 40), 11.4, 10.8, 11.3),
            b(ts(2026, 1, 8, 14, 45), 12.0, 10.0, 11.5),
        ]);

        let report = compute_ib_retest_extension_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        assert_eq!(report.overall_total, 4);
        let b = report.bucket(IbFormationOrder::LowFirst, BreakSide::Up);
        assert_eq!(b.total, 4);
        assert_eq!((b.no_retest, b.retest_100, b.retest_75, b.retest_50, b.retest_25), (1, 3, 3, 2, 1));
        assert_eq!((b.ext_05, b.ext_10, b.ext_15, b.ext_20), (3, 2, 1, 1));
        assert!((b.no_retest_pct() - 25.0).abs() < 1e-9);
        assert!((b.retest_100_pct() - 75.0).abs() < 1e-9);
        assert!((b.retest_75_pct() - 75.0).abs() < 1e-9);
        assert!((b.retest_50_pct() - 50.0).abs() < 1e-9);
        assert!((b.retest_25_pct() - 25.0).abs() < 1e-9);
        assert!((b.ext_05_pct() - 75.0).abs() < 1e-9);
        assert!((b.ext_10_pct() - 50.0).abs() < 1e-9);
        assert!((b.ext_15_pct() - 25.0).abs() < 1e-9);
        assert!((b.ext_20_pct() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn retest_extension_bearish_down_symmetric_mirror() {
        // IB = [9.0, 11.0], range = 2.0, HighFirst (Bearish IB)
        // Down break mirror:
        // 100% = 9.0, 75% = 9.5 (11 - 0.75*2), 50% = 10.0, 25% = 10.5 (11 - 0.25*2)
        // Extensions: +0.5R = 8.0, +1.0R = 7.0, +1.5R = 6.0, +2.0R = 5.0
        let mut bars = Vec::new();
        // Mon: breaks down on bar 14:40, after break hits 100% & 75% (high=9.5) and +0.5R & +1.0R (low=7.0)
        bars.extend([
            b(ts(2026, 1, 5, 14, 30), 11.0, 9.8, 10.2),
            b(ts(2026, 1, 5, 14, 35), 10.4, 9.0, 9.2),
            b(ts(2026, 1, 5, 14, 40), 9.4, 8.6, 8.7),
            b(ts(2026, 1, 5, 14, 45), 9.5, 7.0, 7.5),
        ]);
        // Tue: breaks down on bar 14:40, after break NO retest (high=8.9 < 9.0) and hits +0.5R..+2.0R (low=5.0)
        bars.extend([
            b(ts(2026, 1, 6, 14, 30), 11.0, 9.8, 10.2),
            b(ts(2026, 1, 6, 14, 35), 10.4, 9.0, 9.2),
            b(ts(2026, 1, 6, 14, 40), 9.4, 8.6, 8.7),
            b(ts(2026, 1, 6, 14, 45), 8.9, 5.0, 5.5),
        ]);

        let report = compute_ib_retest_extension_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        let b = report.bucket(IbFormationOrder::HighFirst, BreakSide::Down);
        assert_eq!(b.total, 2);
        assert_eq!((b.no_retest, b.retest_100, b.retest_75, b.retest_50, b.retest_25), (1, 1, 1, 0, 0));
        assert_eq!(b.retest_opposite, 0);
        assert_eq!((b.ext_05, b.ext_10, b.ext_15, b.ext_20), (2, 2, 1, 1));
        assert!((b.no_retest_pct() - 50.0).abs() < 1e-9);
        assert!((b.retest_100_pct() - 50.0).abs() < 1e-9);
        assert!((b.ext_20_pct() - 50.0).abs() < 1e-9);
    }

    #[test]
    fn retest_extension_is_strictly_causal_on_break_bar() {
        // The break bar itself wicks down through 25% (low=9.2) AND up past +2.0R (high=16.0),
        // then closes above IB high (11.5). No bars follow after break_idx.
        // Because touches ON break_idx must NOT count, retest_100..25 and ext_05..20 must all be 0,
        // and no_retest must be 1.
        let bars = vec![
            b(ts(2026, 1, 5, 14, 30), 10.2, 9.0, 9.8),
            b(ts(2026, 1, 5, 14, 35), 11.0, 9.6, 10.8),
            b(ts(2026, 1, 5, 14, 40), 16.0, 9.2, 11.5),
        ];
        let report = compute_ib_retest_extension_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        let b = report.bucket(IbFormationOrder::LowFirst, BreakSide::Up);
        assert_eq!(b.total, 1);
        assert_eq!(b.no_retest, 1);
        assert_eq!((b.retest_100, b.retest_75, b.retest_50, b.retest_25, b.retest_opposite), (0, 0, 0, 0, 0));
        assert_eq!((b.ext_05, b.ext_10, b.ext_15, b.ext_20), (0, 0, 0, 0));
    }

    #[test]
    fn retest_extension_empty_buckets_return_zero_without_nan() {
        let report = compute_ib_retest_extension_report_for_weekdays(
            &[],
            IbSession::NewYork,
            12,
            BreakRule::ByClose,
            &[true; 5],
        );
        assert_eq!(report.overall_total, 0);
        for (order, side) in [
            (IbFormationOrder::LowFirst, BreakSide::Up),
            (IbFormationOrder::HighFirst, BreakSide::Down),
            (IbFormationOrder::HighFirst, BreakSide::Up),
            (IbFormationOrder::LowFirst, BreakSide::Down),
        ] {
            let b = report.bucket(order, side);
            assert_eq!(b.total, 0);
            for pct in [
                b.no_retest_pct(),
                b.retest_100_pct(),
                b.retest_75_pct(),
                b.retest_50_pct(),
                b.retest_25_pct(),
                b.retest_opposite_pct(),
                b.ext_05_pct(),
                b.ext_10_pct(),
                b.ext_15_pct(),
                b.ext_20_pct(),
            ] {
                assert_eq!(pct, 0.0);
                assert!(!pct.is_nan());
            }
        }
    }

    fn bo(t: i64, o: f64, h: f64, l: f64, c: f64) -> OhlcvBar {
        OhlcvBar {
            timestamp: t,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: 0.0,
        }
    }

    #[test]
    fn continuation_buckets_bullish_bearish_flat_and_weekday_filter() {
        let bars = vec![
            // Mon 2026-01-05: Bullish IB (10 -> 11), session continues bullish (10 -> 12)
            bo(ts(2026, 1, 5, 14, 30), 10.0, 11.0, 9.5, 10.5),
            bo(ts(2026, 1, 5, 14, 35), 10.5, 11.5, 10.0, 11.0),
            bo(ts(2026, 1, 5, 14, 40), 11.0, 12.5, 10.5, 12.0),
            // Tue 2026-01-06: Bullish IB (10 -> 11), session reverses bearish (10 -> 9)
            bo(ts(2026, 1, 6, 14, 30), 10.0, 11.0, 9.5, 10.5),
            bo(ts(2026, 1, 6, 14, 35), 10.5, 11.5, 10.0, 11.0),
            bo(ts(2026, 1, 6, 14, 40), 11.0, 11.2, 8.8, 9.0),
            // Wed 2026-01-07: Bullish IB (10 -> 11), session ends flat (10 -> 10)
            bo(ts(2026, 1, 7, 14, 30), 10.0, 11.0, 9.5, 10.5),
            bo(ts(2026, 1, 7, 14, 35), 10.5, 11.5, 10.0, 11.0),
            bo(ts(2026, 1, 7, 14, 40), 11.0, 11.2, 9.8, 10.0),
            // Thu 2026-01-08: Bearish IB (10 -> 9), session continues bearish (10 -> 8)
            bo(ts(2026, 1, 8, 14, 30), 10.0, 10.5, 9.2, 9.5),
            bo(ts(2026, 1, 8, 14, 35), 9.5, 9.8, 8.8, 9.0),
            bo(ts(2026, 1, 8, 14, 40), 9.0, 9.2, 7.8, 8.0),
            // Fri 2026-01-09: Flat IB (10 -> 10), session flat (10 -> 10)
            bo(ts(2026, 1, 9, 14, 30), 10.0, 10.5, 9.5, 10.2),
            bo(ts(2026, 1, 9, 14, 35), 10.2, 10.4, 9.6, 10.0),
            bo(ts(2026, 1, 9, 14, 40), 10.0, 10.3, 9.7, 10.0),
        ];

        let all =
            compute_ib_continuation_report_for_weekdays(&bars, IbSession::NewYork, 2, &[true; 5]);
        assert_eq!(all.overall_total, 5);
        assert_eq!(all.bullish_open.total, 3);
        assert_eq!(all.bullish_open.continued, 1);
        assert_eq!(all.bullish_open.reversed, 1);
        assert_eq!(all.bullish_open.flat, 1);
        assert!((all.bullish_open.continued_pct() - 100.0 / 3.0).abs() < 1e-9);
        assert_eq!(all.bearish_open.total, 1);
        assert_eq!(all.bearish_open.continued, 1);
        assert_eq!(all.bearish_open.reversed, 0);
        assert_eq!(all.bearish_open.flat, 0);
        assert!((all.bearish_open.continued_pct() - 100.0).abs() < 1e-9);
        assert_eq!(all.flat_open.total, 1);
        assert_eq!(all.flat_open.flat, 1);

        // Weekday filter: Monday only -> Bearish & Flat buckets empty -> 0.0% (no NaN)
        let mon_only = compute_ib_continuation_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            &[true, false, false, false, false],
        );
        assert_eq!(mon_only.overall_total, 1);
        assert_eq!(mon_only.bullish_open.continued, 1);
        assert_eq!(mon_only.bearish_open.total, 0);
        assert_eq!(mon_only.bearish_open.continued_pct(), 0.0);
        assert!(!mon_only.bearish_open.continued_pct().is_nan());
        assert_eq!(mon_only.flat_open.flat_pct(), 0.0);
        assert!(!mon_only.flat_open.flat_pct().is_nan());

        // Empty input
        let empty =
            compute_ib_continuation_report_for_weekdays(&[], IbSession::NewYork, 12, &[true; 5]);
        assert_eq!(empty.overall_total, 0);
        assert_eq!(empty.bullish_open.continued_pct(), 0.0);
        assert!(!empty.bullish_open.continued_pct().is_nan());
    }

    #[test]
    fn levels_report_exact_hits_no_lookahead_and_empty_safe() {
        // IB = [9.0, 11.0], range = 2.0
        // Downside: -0.5=8.0, -1.0=7.0, ..., -4.0=1.0
        // Upside:   +0.5=12.0, +1.0=13.0, ..., +4.0=19.0
        let bars = vec![
            // Mon: post hits up to +4.0R (19.0) and down to -1.5R (6.0)
            b(ts(2026, 1, 5, 14, 30), 10.5, 9.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 11.0, 9.5, 10.5),
            b(ts(2026, 1, 5, 14, 40), 19.0, 6.0, 12.0),
            // Tue: post hits down to -4.0R (1.0) and up to +0.5R (12.0)
            b(ts(2026, 1, 6, 14, 30), 10.5, 9.0, 10.0),
            b(ts(2026, 1, 6, 14, 35), 11.0, 9.5, 10.5),
            b(ts(2026, 1, 6, 14, 40), 12.0, 1.0, 8.0),
        ];

        let r = compute_ib_levels_report_for_weekdays(&bars, IbSession::NewYork, 2, &[true; 5]);
        assert_eq!(r.total_sessions, 2);
        // -4.0R (idx 0): 1/2 = 50%
        assert_eq!(r.levels[0].multiple, -4.0);
        assert_eq!(r.levels[0].count, 1);
        assert!((r.levels[0].pct - 50.0).abs() < 1e-9);
        // -1.5R (idx 5): 2/2 = 100%
        assert_eq!(r.levels[5].multiple, -1.5);
        assert_eq!(r.levels[5].count, 2);
        assert!((r.levels[5].pct - 100.0).abs() < 1e-9);
        // -0.5R (idx 7): 2/2 = 100%
        assert_eq!(r.levels[7].multiple, -0.5);
        assert_eq!(r.levels[7].count, 2);
        // +0.5R (idx 8): 2/2 = 100%
        assert_eq!(r.levels[8].multiple, 0.5);
        assert_eq!(r.levels[8].count, 2);
        // +1.0R (idx 9): 1/2 = 50%
        assert_eq!(r.levels[9].multiple, 1.0);
        assert_eq!(r.levels[9].count, 1);
        // +4.0R (idx 15): 1/2 = 50%
        assert_eq!(r.levels[15].multiple, 4.0);
        assert_eq!(r.levels[15].count, 1);

        // Strict no-lookahead: if there are no bars after IB closes, every level is 0.
        let ib_only = vec![
            b(ts(2026, 1, 5, 14, 30), 100.0, 1.0, 10.0),
            b(ts(2026, 1, 5, 14, 35), 100.0, 1.0, 10.0),
        ];
        let no_post =
            compute_ib_levels_report_for_weekdays(&ib_only, IbSession::NewYork, 2, &[true; 5]);
        assert_eq!(no_post.total_sessions, 1);
        assert!(no_post.levels.iter().all(|h| h.count == 0 && h.pct == 0.0));

        // Empty input: 0.0% without NaN
        let empty = compute_ib_levels_report_for_weekdays(&[], IbSession::NewYork, 12, &[true; 5]);
        assert_eq!(empty.total_sessions, 0);
        assert!(empty
            .levels
            .iter()
            .all(|h| h.count == 0 && h.pct == 0.0 && !h.pct.is_nan()));
    }

    #[test]
    fn formation_order_recent_sessions_keeps_at_most_five_chronological() {
        // 7 sessions across two weeks (Mon..Fri Jan 5..9, Mon..Tue Jan 12..13)
        let dates = [
            (2026, 1, 5),
            (2026, 1, 6),
            (2026, 1, 7),
            (2026, 1, 8),
            (2026, 1, 9),
            (2026, 1, 12),
            (2026, 1, 13),
        ];
        let mut bars = Vec::new();
        for (y, m, d) in dates {
            bars.push(b(ts(y, m, d, 14, 30), 10.5, 9.0, 10.0));
            bars.push(b(ts(y, m, d, 14, 35), 11.0, 9.5, 10.5));
            bars.push(b(ts(y, m, d, 14, 40), 12.0, 9.5, 11.5));
        }

        let stats = compute_ib_formation_report_for_weekdays(
            &bars,
            IbSession::NewYork,
            2,
            BreakRule::ByClose,
            &[true; 5],
        );
        assert_eq!(stats.overall_total, 7);
        assert_eq!(stats.recent_sessions.len(), 5);
        let keys: Vec<i64> = stats.recent_sessions.iter().map(|s| s.date_key).collect();
        assert_eq!(
            keys,
            vec![
                days_from_civil(2026, 1, 7),
                days_from_civil(2026, 1, 8),
                days_from_civil(2026, 1, 9),
                days_from_civil(2026, 1, 12),
                days_from_civil(2026, 1, 13),
            ]
        );
        assert_eq!(stats.latest.map(|s| s.date_key), keys.last().copied());
    }
}
