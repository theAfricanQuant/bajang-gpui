//! Fortress powered initial balance statistics view.
use crate::theme::*;
use bajang_core::extra_stats::{GapFillStatsReport, OpeningCandleStatsReport};
use bajang_core::ib_stats::{
    compute_ib_by_color, compute_ib_decision_stats, IbColorBreakdown, IbOutcome, IbSession,
    IbStatsReport, Weekday,
};
use bajang_core::indicators::OhlcvBar;
use bajang_core::power_hour::{compute_power_hour, PowerHourOutcome, PowerHourSummary};
use bajang_data::fortress::{load_fortress_bars, StatsWindow, FORTRESS_ASSETS};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    asset_idx: usize,
    window: StatsWindowKey,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StatsWindowKey {
    SixMonths,
    OneYear,
    ThreeYears,
    All,
}
impl From<StatsWindow> for StatsWindowKey {
    fn from(w: StatsWindow) -> Self {
        match w {
            StatsWindow::SixMonths => Self::SixMonths,
            StatsWindow::OneYear => Self::OneYear,
            StatsWindow::ThreeYears => Self::ThreeYears,
            StatsWindow::All => Self::All,
        }
    }
}

pub struct StatsState {
    pub study: StatsStudy,
    pub asset_idx: usize,
    pub window: StatsWindow,
    pub weekday: Option<Weekday>,
    pub session: IbSession,
    pub day_by_day_open: bool,
    cache: HashMap<CacheKey, Result<Vec<OhlcvBar>, String>>,
    pub error: Option<String>,
    pub source_label: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsStudy {
    #[default]
    Ib,
    GapFill,
    OpeningCandle,
    PowerHour,
}

#[derive(Debug, Clone)]
pub struct PowerHourStatsReport {
    pub summary: PowerHourSummary,
    pub weekday: Option<Weekday>,
}

pub fn compute_power_hour_report(
    bars: &[OhlcvBar],
    weekday: Option<Weekday>,
) -> PowerHourStatsReport {
    let (mut days, _) = compute_power_hour(bars);
    if let Some(weekday) = weekday {
        days.retain(|day| {
            let weekday_index = (day.date_key + 4).rem_euclid(7);
            matches!(
                (weekday, weekday_index),
                (Weekday::Mon, 1)
                    | (Weekday::Tue, 2)
                    | (Weekday::Wed, 3)
                    | (Weekday::Thu, 4)
                    | (Weekday::Fri, 5)
            )
        });
    }
    let mut summary = PowerHourSummary {
        total_days: 0,
        broke_high: 0,
        broke_low: 0,
        broke_both: 0,
        no_break: 0,
    };
    for day in &days {
        summary.total_days += 1;
        match day.outcome {
            PowerHourOutcome::NoBreak => summary.no_break += 1,
            PowerHourOutcome::BrokeHigh => summary.broke_high += 1,
            PowerHourOutcome::BrokeLow => summary.broke_low += 1,
            PowerHourOutcome::BrokeBoth => summary.broke_both += 1,
        }
    }
    PowerHourStatsReport { summary, weekday }
}
impl Default for StatsState {
    fn default() -> Self {
        Self {
            study: StatsStudy::Ib,
            asset_idx: 0,
            window: StatsWindow::OneYear,
            weekday: None,
            session: IbSession::NewYork,
            day_by_day_open: false,
            cache: HashMap::new(),
            error: None,
            source_label: "Fortress M5 · XAUUSD · loading…".into(),
        }
    }
}
impl StatsState {
    pub fn cached_bars(&self, asset_idx: usize, window: StatsWindow) -> Option<&[OhlcvBar]> {
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache
            .get(&key)
            .and_then(|r| r.as_ref().ok())
            .map(Vec::as_slice)
    }

    pub fn has_cached_result(&self, asset_idx: usize, window: StatsWindow) -> bool {
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache.contains_key(&key)
    }

    pub fn cache_result(
        &mut self,
        asset_idx: usize,
        window: StatsWindow,
        result: Result<Vec<OhlcvBar>, String>,
    ) {
        if asset_idx.min(FORTRESS_ASSETS.len() - 1) == self.asset_idx.min(FORTRESS_ASSETS.len() - 1)
            && window == self.window
        {
            self.error = result
                .as_ref()
                .err()
                .map(|e| format!("Fortress data unavailable: {e}"));
            self.source_label = format!("Fortress M5 · {}", FORTRESS_ASSETS[self.asset_idx].symbol);
        }
        let key = CacheKey {
            asset_idx: asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: window.into(),
        };
        self.cache.insert(key, result);
    }

    pub fn ensure_loaded(&mut self) {
        let asset_idx = self.asset_idx.min(FORTRESS_ASSETS.len() - 1);
        let key = CacheKey {
            asset_idx,
            window: self.window.into(),
        };
        if !self.cache.contains_key(&key) {
            let asset = FORTRESS_ASSETS[asset_idx];
            let result = load_fortress_bars(asset.symbol, self.window, None)
                .map(|bars| {
                    bars.into_iter()
                        .map(|b| OhlcvBar {
                            timestamp: b.timestamp,
                            open: b.open,
                            high: b.high,
                            low: b.low,
                            close: b.close,
                            volume: b.volume,
                        })
                        .collect()
                })
                .map_err(|e| e.to_string());
            self.cache.insert(key, result);
        }
        match self.cache.get(&key).expect("cache key inserted") {
            Ok(bars) => {
                self.error = None;
                let first = bars
                    .first()
                    .map(|b| date(b.timestamp))
                    .unwrap_or_else(|| "—".into());
                let last = bars
                    .last()
                    .map(|b| date(b.timestamp))
                    .unwrap_or_else(|| "—".into());
                self.source_label = format!(
                    "Fortress M5 · {} · {first} → {last}",
                    FORTRESS_ASSETS[asset_idx].symbol
                );
            }
            Err(e) => {
                self.error = Some(format!("Fortress data unavailable: {e}"));
                self.source_label = format!("Fortress M5 · {}", FORTRESS_ASSETS[asset_idx].symbol);
            }
        }
    }
    pub fn bars(&self) -> Option<&[OhlcvBar]> {
        let key = CacheKey {
            asset_idx: self.asset_idx.min(FORTRESS_ASSETS.len() - 1),
            window: self.window.into(),
        };
        self.cache
            .get(&key)
            .and_then(|r| r.as_ref().ok())
            .map(Vec::as_slice)
    }
}
fn date(ts: i64) -> String {
    let z = ts.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}
pub fn pct_str(n: usize, total: usize) -> String {
    if total == 0 {
        "0.0%".into()
    } else {
        format!("{:.1}%", n as f64 * 100.0 / total as f64)
    }
}
fn price(v: f64) -> String {
    if v.abs() >= 1000. {
        format!("{v:.2}")
    } else {
        format!("{v:.5}")
    }
}
fn card(title: &str, value: String, sub: String) -> impl IntoElement {
    div()
        .flex_1()
        .min_w(px(120.))
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(div().text_xs().text_color(MUTED).child(title.to_string()))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(TEXT)
                .child(value),
        )
        .child(div().text_xs().text_color(MUTED).child(sub))
}
fn bar_row(label: &str, count: usize, total: usize, color: Rgba) -> impl IntoElement {
    let pct = if total == 0 {
        0.0
    } else {
        count as f32 * 100.0 / total as f32
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .py_1()
        .child(
            div()
                .w(px(144.))
                .text_sm()
                .text_color(TEXT)
                .child(label.to_string()),
        )
        .child(
            div().flex_1().h(px(9.)).rounded_full().bg(ROW_ALT).child(
                div()
                    .h(px(9.))
                    .w(relative(pct.min(100.) / 100.))
                    .rounded_full()
                    .bg(color),
            ),
        )
        .child(
            div()
                .w(px(110.))
                .text_right()
                .text_xs()
                .text_color(MUTED)
                .child(format!("{}  ({count} / {total})", pct_str(count, total))),
        )
}
fn date_key(d: i64) -> String {
    date(d * 86400)
}
pub fn render_body(
    report: Option<&IbStatsReport>,
    all_report: Option<&IbStatsReport>,
    ib_bars: usize,
    error: Option<&str>,
    source: &str,
    session: IbSession,
    day_by_day_open: bool,
    study: StatsStudy,
    gap_report: Option<&GapFillStatsReport>,
    opening_report: Option<&OpeningCandleStatsReport>,
    power_hour_report: Option<&PowerHourStatsReport>,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    if study == StatsStudy::GapFill {
        return render_extra(source, error, ExtraReport::Gap(gap_report));
    }
    if study == StatsStudy::OpeningCandle {
        return render_extra(source, error, ExtraReport::Opening(opening_report, ib_bars));
    }
    if study == StatsStudy::PowerHour {
        return render_extra(source, error, ExtraReport::PowerHour(power_hour_report));
    }
    let metadata = source
        .split_once(" → ")
        .map(|(prefix, range)| {
            format!(
                "{prefix} · {} IB{} ({}m) · {range}",
                session.label(),
                ib_bars,
                ib_bars * 5
            )
        })
        .unwrap_or_else(|| {
            format!(
                "{source} · {} IB{} ({}m)",
                session.label(),
                ib_bars,
                ib_bars * 5
            )
        });
    let root = div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata));
    if let Some(e) = error {
        return root.child(
            div()
                .p_3()
                .rounded_md()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .child(e.to_string()),
        );
    }
    let Some(r) = report else {
        return root.child(
            div()
                .p_3()
                .text_color(MUTED)
                .child("No Fortress bars available for this selection."),
        );
    };
    let decision = all_report.map(|a| compute_ib_decision_stats(a, r));
    let (likely, p) = if r.total_days == 0 {
        ("No Break", 0)
    } else {
        [
            ("Single Up", r.single_up),
            ("Single Down", r.single_down),
            ("Double Break", r.double_break),
            ("No Break", r.no_break),
        ]
        .into_iter()
        .max_by_key(|x| x.1)
        .unwrap()
    };
    let kpis = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(card(
            "Sample Days",
            r.total_days.to_string(),
            format!("IB{ib_bars} · {}m", ib_bars * 5),
        ))
        .child(card(
            "Avg IB Range",
            price(r.avg_ib_range),
            "Fortress M5".into(),
        ))
        .child(card(
            "Most Likely Outcome",
            likely.into(),
            pct_str(p, r.total_days),
        ))
        .child(card(
            "Double Break %",
            pct_str(r.double_break, r.total_days),
            format!("{} days", r.double_break),
        ));
    let by_color = compute_ib_by_color(r);
    let color_card = |title: &str, counts: IbColorBreakdown| {
        let total = counts.total;
        let segments = [
            ("Single High", counts.single_up, 0x1f8fff),
            ("Single Low", counts.single_down, 0x334155),
            ("Double Break", counts.double_break, 0xcbd5e1),
            ("No Break", counts.no_break, 0x64748b),
        ];
        let bar = segments.into_iter().fold(
            div()
                .flex()
                .flex_col()
                .w(px(100.))
                .h(px(180.))
                .rounded_md()
                .overflow_hidden(),
            |bar, (_label, count, color)| {
                let share = if total == 0 {
                    0.
                } else {
                    count as f32 / total as f32
                };
                bar.when(share > 0., |bar| {
                    bar.child(
                        div()
                            .w_full()
                            .h(relative(share))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(if color == 0xcbd5e1 {
                                rgb(0x334155)
                            } else {
                                rgb(0xffffff)
                            })
                            .bg(rgb(color))
                            .child(if share >= 0.10 {
                                format!("{:.0}%", share * 100.)
                            } else {
                                String::new()
                            }),
                    )
                })
            },
        );
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if title == "Bullish IB" {
                        rgb(0x4ade80)
                    } else {
                        rgb(0xf87171)
                    })
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(if title == "Bullish IB" {
                                rgb(0x4ade80)
                            } else {
                                rgb(0xf87171)
                            }),
                    )
                    .child(title.to_string()),
            )
            .child(bar)
            .child(
                div()
                    .text_xs()
                    .text_color(MUTED)
                    .child(format!("n={total}")),
            )
    };
    let legend = [
        ("Single High", 0x1f8fff),
        ("Single Low", 0x334155),
        ("Double Break", 0xcbd5e1),
        ("No Break", 0x64748b),
    ]
    .into_iter()
    .fold(
        div().flex().flex_row().flex_wrap().justify_center().gap_2(),
        |row, (label, color)| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                    .child(div().text_xs().text_color(MUTED).child(label)),
            )
        },
    );
    let frequency_group = |label: &str, c: IbColorBreakdown| {
        let rows = [
            ("Single High", c.single_up),
            ("Single Low", c.single_down),
            ("Double Break", c.double_break),
            ("No Break", c.no_break),
        ];
        rows.into_iter()
            .fold(
                div().flex().flex_col().gap_1().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if label == "Bullish IB" {
                            rgb(0x4ade80)
                        } else {
                            rgb(0xf87171)
                        })
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(if label == "Bullish IB" {
                                    rgb(0x4ade80)
                                } else {
                                    rgb(0xf87171)
                                }),
                        )
                        .child(label.to_string()),
                ),
                |el, (name, count)| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(MUTED)
                            .child(div().flex_1().child(name))
                            .child(div().w(px(64.)).text_right().child(count.to_string()))
                            .child(div().w(px(48.)).text_right().child(pct_str(count, c.total))),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child(div().flex_1().child("Total"))
                    .child(div().w(px(64.)).text_right().child(c.total.to_string()))
                    .child(
                        div()
                            .w(px(48.))
                            .text_right()
                            .child(pct_str(c.total, c.total)),
                    ),
            )
    };
    let color_panel = div()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("IB by Color"),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_end()
                        .justify_center()
                        .gap_6()
                        .child(color_card("Bullish IB", by_color.green))
                        .child(color_card("Bearish IB", by_color.red)),
                )
                .child(legend),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Insights Frequency"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(MUTED)
                        .child(div().flex_1().child("Category"))
                        .child(div().w(px(64.)).text_right().child("Frequency"))
                        .child(div().w(px(48.)).text_right().child("%")),
                )
                .child(frequency_group("Bullish IB", by_color.green))
                .child(frequency_group("Bearish IB", by_color.red))
                .when(by_color.doji.total > 0, |el| {
                    el.child(div().text_xs().text_color(MUTED).child(format!(
                        "Doji IBs: {} (excluded from Bullish/Bearish bars)",
                        by_color.doji.total
                    )))
                }),
        );
    let outcomes = div()
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child("Outcomes"),
        )
        .child(bar_row("Single Up", r.single_up, r.total_days, UP_FG))
        .child(bar_row("Single Down", r.single_down, r.total_days, DOWN_FG))
        .child(bar_row(
            "Double Break",
            r.double_break,
            r.total_days,
            ACCENT,
        ))
        .child(bar_row("No Break", r.no_break, r.total_days, MUTED));
    let extensions = div()
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(TEXT)
                .child("Extensions"),
        )
        .child(bar_row("0.5x", r.ext_05x_hits, r.total_days, ACCENT))
        .child(bar_row("1.0x", r.ext_10x_hits, r.total_days, ACCENT))
        .child(bar_row("1.5x", r.ext_15x_hits, r.total_days, ACCENT))
        .child(bar_row("2.0x", r.ext_20x_hits, r.total_days, ACCENT));
    let shown = r.days.len().min(60);
    let caption = format!("Showing latest {shown} of {} days", r.days.len());
    let headers = [
        ("Date", 80.),
        ("Day", 42.),
        ("IB High", 78.),
        ("IB Low", 78.),
        ("Range", 78.),
        ("Outcome", 110.),
        ("Ext", 145.),
    ]
    .into_iter()
    .fold(
        div().flex().flex_row().gap_1().p_2().bg(ROW_ALT),
        |row, (name, w)| {
            row.child(
                div()
                    .w(px(w))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(MUTED)
                    .child(name),
            )
        },
    );
    let rows = r
        .days
        .iter()
        .take(60)
        .fold(div().flex().flex_col(), |list, d| {
            let outcome = match d.outcome {
                IbOutcome::SingleUp => "Single Up",
                IbOutcome::SingleDown => "Single Down",
                IbOutcome::DoubleBreak => "Double Break",
                IbOutcome::NoBreak => "No Break",
            };
            let ext = [d.ext_05x, d.ext_10x, d.ext_15x, d.ext_20x]
                .iter()
                .map(|v| if *v { "●" } else { "○" })
                .collect::<Vec<_>>()
                .join(" ");
            list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(BORDER)
                    .child(
                        div()
                            .w(px(80.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(date_key(d.date_key)),
                    )
                    .child(
                        div()
                            .w(px(42.))
                            .text_xs()
                            .text_color(MUTED)
                            .child(format!("{:?}", d.weekday)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_high)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_low)),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_xs()
                            .text_color(TEXT)
                            .child(price(d.ib_range)),
                    )
                    .child(
                        div()
                            .w(px(110.))
                            .text_xs()
                            .text_color(if matches!(d.outcome, IbOutcome::SingleUp) {
                                UP_FG
                            } else if matches!(d.outcome, IbOutcome::SingleDown) {
                                DOWN_FG
                            } else {
                                ACCENT
                            })
                            .child(outcome),
                    )
                    .child(div().w(px(145.)).text_xs().text_color(ACCENT).child(ext)),
            )
        });
    let mut table = div()
        .flex()
        .flex_col()
        .min_h(px(150.))
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .p_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Day by day"),
                )
                .child(div().text_xs().text_color(MUTED).child(caption)),
        )
        .child(headers)
        .child(rows);
    let should = div()
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .text_color(TEXT)
        .child("Should I Trade Today?");
    let mut decision_rows = div().flex().flex_col().gap_2().child(should);
    if let Some(d) = decision {
        let bucket_card = |title: &str, c: bajang_core::ib_stats::DecisionCounts, latest: bool| {
            div()
                .flex_1()
                .p_3()
                .rounded_lg()
                .bg(if latest { UP_BG } else { CARD })
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child(title.to_string()),
                )
                .child(div().text_xs().text_color(MUTED).child(format!(
                    "Single {} · Double {} · 1.0x {} · n {}",
                    pct_str(c.single_break_count, c.count),
                    pct_str(c.double_break_count, c.count),
                    pct_str(c.ext_10x_count, c.count),
                    c.count
                )))
        };
        let latest = d
            .latest_bucket
            .map(|b| {
                format!(
                    "Latest: {:?} (P{:.0})",
                    b,
                    d.latest_percentile.unwrap_or(0.)
                )
            })
            .unwrap_or_else(|| "Latest: —".into());
        let size = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(TEXT)
                            .child("IB Size Edge"),
                    )
                    .child(div().text_xs().text_color(ACCENT).child(latest)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(bucket_card(
                        "Small",
                        d.small,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Small)
                        ),
                    ))
                    .child(bucket_card(
                        "Medium",
                        d.medium,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Medium)
                        ),
                    ))
                    .child(bucket_card(
                        "Large",
                        d.large,
                        matches!(
                            d.latest_bucket,
                            Some(bajang_core::ib_stats::IbSizeBucket::Large)
                        ),
                    )),
            );
        let fb = d.first_break;
        let hold = |label: &str, total: usize, held: usize, reversed: usize| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(TEXT).child(format!(
                    "{label} → {} hold / {} reverse (n {total})",
                    pct_str(held, total),
                    pct_str(reversed, total)
                )))
                .child(
                    div().flex().h(px(8.)).rounded_full().bg(ROW_ALT).child(
                        div()
                            .h(px(8.))
                            .w(relative(if total == 0 {
                                0.
                            } else {
                                held as f32 / total as f32
                            }))
                            .rounded_full()
                            .bg(UP_FG),
                    ),
                )
        };
        let first = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child("First-Break Hold vs. Reversal"),
            )
            .child(hold(
                "When Up breaks first",
                fb.up_first_total,
                fb.up_first_held,
                fb.up_first_reversed,
            ))
            .child(hold(
                "When Down breaks first",
                fb.down_first_total,
                fb.down_first_held,
                fb.down_first_reversed,
            ));
        let prior_row = |name: &str, c: bajang_core::ib_stats::PriorDayCounts, active: bool| {
            div()
                .flex()
                .justify_between()
                .px_1()
                .py_1()
                .rounded_sm()
                .bg(if active { UP_BG } else { CARD })
                .text_xs()
                .text_color(TEXT)
                .child(format!(
                    "{name}   {}   {}   {}   n {}",
                    pct_str(c.next_single, c.next_total),
                    pct_str(c.next_double, c.next_total),
                    pct_str(c.next_no_break, c.next_total),
                    c.next_total
                ))
        };
        let prior = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_lg()
            .bg(CARD)
            .border_1()
            .border_color(BORDER)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(TEXT)
                    .child("Prior-Day Context"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(MUTED)
                    .child("After   Single %   Double %   No Break %   n"),
            )
            .child(prior_row(
                "Single Up",
                d.prior_single_up,
                matches!(d.latest_prior_outcome, Some(IbOutcome::SingleUp)),
            ))
            .child(prior_row(
                "Single Down",
                d.prior_single_down,
                matches!(d.latest_prior_outcome, Some(IbOutcome::SingleDown)),
            ))
            .child(prior_row(
                "Double Break",
                d.prior_double_break,
                matches!(d.latest_prior_outcome, Some(IbOutcome::DoubleBreak)),
            ))
            .child(prior_row(
                "No Break",
                d.prior_no_break,
                matches!(d.latest_prior_outcome, Some(IbOutcome::NoBreak)),
            ));
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri"];
        let weekday = d.weekdays.iter().enumerate().fold(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Weekday Edge"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(MUTED)
                        .child("Day   Single %   Double %   1.0x %   n"),
                ),
            |el, (i, (_, c))| {
                el.child(div().text_xs().text_color(TEXT).child(format!(
                    "{}   {}   {}   {}   n {}",
                    names[i],
                    pct_str(c.single_break_count, c.count),
                    pct_str(c.double_break_count, c.count),
                    pct_str(c.ext_10x_count, c.count),
                    c.count
                )))
            },
        );
        decision_rows = decision_rows
            .child(div().flex().flex_row().gap_2().child(size).child(first))
            .child(div().flex().flex_row().gap_2().child(prior).child(weekday));
    }
    let toggle = div()
        .id("day-by-day-toggle")
        .px_3()
        .py_2()
        .rounded_md()
        .bg(ROW_ALT)
        .text_sm()
        .text_color(TEXT)
        .cursor_pointer()
        .child(if day_by_day_open {
            "Hide Day by day".to_string()
        } else {
            format!("Show Day by day ({})", r.days.len())
        })
        .on_click(on_toggle);
    table = table.when(!day_by_day_open, |el| {
        el.child(div().h(px(0.)).overflow_hidden())
    });
    root.child(kpis)
        .child(color_panel)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(outcomes)
                .child(extensions),
        )
        .child(decision_rows)
        .child(toggle)
        .when(day_by_day_open, |el| el.child(table))
}

enum ExtraReport<'a> {
    Gap(Option<&'a GapFillStatsReport>),
    Opening(Option<&'a OpeningCandleStatsReport>, usize),
    PowerHour(Option<&'a PowerHourStatsReport>),
}

fn render_extra(source: &str, error: Option<&str>, report: ExtraReport<'_>) -> Stateful<Div> {
    let (metadata, cards, bars, note) = match report {
        ExtraReport::Gap(r) => {
            let metadata = format!("{source} · UTC trading days");
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Total Days",
                    r.total_days.to_string(),
                    "UTC trading days".into(),
                ))
                .child(card(
                    "Gap Up / Down",
                    format!("{} / {}", r.gap_up, r.gap_down),
                    format!("{} flat", r.flat),
                ))
                .child(card(
                    "100% Fill %",
                    pct_str(r.filled_100, r.total_days),
                    format!("{} / {}", r.filled_100, r.total_days),
                ))
                .child(card(
                    "Avg Gap Size",
                    price(r.avg_gap_size),
                    "Fortress M5".into(),
                ));
            let bars = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Gap Direction & Fill Rates"),
                )
                .child(bar_row("Gap Up %", r.gap_up, r.total_days, UP_FG))
                .child(bar_row("Gap Down %", r.gap_down, r.total_days, DOWN_FG))
                .child(bar_row("Flat %", r.flat, r.total_days, MUTED))
                .child(bar_row("50% Fill", r.filled_50, r.total_days, ACCENT))
                .child(bar_row("75% Fill", r.filled_75, r.total_days, ACCENT))
                .child(bar_row("100% Fill", r.filled_100, r.total_days, ACCENT));
            (
                metadata,
                cards,
                bars,
                "Gap Fill uses UTC trading days and skips weekends.",
            )
        }
        ExtraReport::Opening(r, ib_bars) => {
            let metadata = format!("{source} · IB{ib_bars} · {}m", ib_bars * 5);
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let cont_total = r.bullish + r.bearish;
            let cont_count = r.bullish_continued + r.bearish_continued;
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Total Days",
                    r.total_days.to_string(),
                    format!("IB{ib_bars} · {}m", ib_bars * 5),
                ))
                .child(card(
                    "Bullish %",
                    pct_str(r.bullish, r.total_days),
                    format!("{} / {}", r.bullish, r.total_days),
                ))
                .child(card(
                    "Bearish %",
                    pct_str(r.bearish, r.total_days),
                    format!("{} / {}", r.bearish, r.total_days),
                ))
                .child(card(
                    "Avg Continuation %",
                    pct_str(cont_count, cont_total),
                    format!("{cont_count} / {cont_total}"),
                ));
            let bars = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Opening Candle Outcomes"),
                )
                .child(bar_row("Bullish %", r.bullish, r.total_days, UP_FG))
                .child(bar_row("Bearish %", r.bearish, r.total_days, DOWN_FG))
                .child(bar_row("Doji %", r.doji, r.total_days, MUTED))
                .child(bar_row(
                    "Bullish Continued %",
                    r.bullish_continued,
                    r.bullish,
                    UP_FG,
                ))
                .child(bar_row(
                    "Bearish Continued %",
                    r.bearish_continued,
                    r.bearish,
                    DOWN_FG,
                ));
            (
                metadata,
                cards,
                bars,
                "Opening Candle uses the DST-aware New York 09:30–16:00 ET session.",
            )
        }
        ExtraReport::PowerHour(r) => {
            let weekday = r.and_then(|report| report.weekday).map(|day| match day {
                Weekday::Mon => "Mon",
                Weekday::Tue => "Tue",
                Weekday::Wed => "Wed",
                Weekday::Thu => "Thu",
                Weekday::Fri => "Fri",
            });
            let metadata = weekday.map_or_else(
                || format!("{source} · Power Hour · all weekdays"),
                |day| format!("{source} · Power Hour · {day}"),
            );
            let Some(r) = r else {
                return extra_empty(metadata, error);
            };
            let s = r.summary;
            let broke_any = s.broke_high + s.broke_low + s.broke_both;
            let cards = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(card(
                    "Sample Days",
                    s.total_days.to_string(),
                    "Trading dates with reference range".into(),
                ))
                .child(card(
                    "Any Breakout",
                    pct_str(broke_any, s.total_days),
                    format!("{} / {} days", broke_any, s.total_days),
                ))
                .child(card(
                    "Broke Both Sides",
                    pct_str(s.broke_both, s.total_days),
                    format!("{} / {} days", s.broke_both, s.total_days),
                ))
                .child(card(
                    "No Break",
                    pct_str(s.no_break, s.total_days),
                    format!("{} / {} days", s.no_break, s.total_days),
                ));
            let bars = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(CARD)
                .border_1()
                .border_color(BORDER)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(TEXT)
                        .child("Power Hour Breakout Outcomes"),
                )
                .child(bar_row(
                    "Broke High Only",
                    s.broke_high,
                    s.total_days,
                    UP_FG,
                ))
                .child(bar_row(
                    "Broke Low Only",
                    s.broke_low,
                    s.total_days,
                    DOWN_FG,
                ))
                .child(bar_row(
                    "Broke Both Sides",
                    s.broke_both,
                    s.total_days,
                    ACCENT,
                ))
                .child(bar_row("No Break", s.no_break, s.total_days, MUTED));
            (
                metadata,
                cards,
                bars,
                "Reference range 09:30–15:00 ET; Power Hour 15:00–16:00 ET. UTC-derived US DST: EDT UTC−4, EST UTC−5; closes beyond the range count, wick-only pokes do not.",
            )
        }
    };
    div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata))
        .child(cards)
        .child(bars)
        .child(div().text_xs().text_color(MUTED).child(note))
}

fn extra_empty(metadata: String, error: Option<&str>) -> Stateful<Div> {
    let root = div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(metadata));
    if let Some(e) = error {
        root.child(
            div()
                .p_3()
                .rounded_md()
                .bg(DOWN_BG)
                .text_color(DOWN_FG)
                .child(e.to_string()),
        )
    } else {
        root.child(
            div()
                .p_3()
                .text_color(MUTED)
                .child("No Fortress bars available for this selection."),
        )
    }
}
#[cfg(test)]
mod tests {
    use crate::stats_view::{pct_str, StatsStudy};
    #[test]
    fn study_defaults_to_ib() {
        assert_eq!(StatsStudy::default(), StatsStudy::Ib);
    }
    #[test]
    fn pct_formatting() {
        assert_eq!(pct_str(0, 0), "0.0%");
        assert_eq!(pct_str(3, 4), "75.0%");
    }

    #[test]
    fn power_hour_report_handles_empty_bars_and_weekday_filter() {
        let report = crate::stats_view::compute_power_hour_report(
            &[],
            Some(crate::stats_view::Weekday::Mon),
        );
        assert_eq!(report.summary.total_days, 0);
        assert_eq!(
            pct_str(report.summary.broke_both, report.summary.total_days),
            "0.0%"
        );
    }
}
