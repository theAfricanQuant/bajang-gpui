//! Fortress powered initial balance statistics view.
use crate::theme::*;
use bajang_core::ib_stats::{IbOutcome, IbStatsReport, Weekday};
use bajang_core::indicators::OhlcvBar;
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
    pub asset_idx: usize,
    pub window: StatsWindow,
    pub weekday: Option<Weekday>,
    cache: HashMap<CacheKey, Result<Vec<OhlcvBar>, String>>,
    pub error: Option<String>,
    pub source_label: String,
}
impl Default for StatsState {
    fn default() -> Self {
        Self {
            asset_idx: 0,
            window: StatsWindow::SixMonths,
            weekday: None,
            cache: HashMap::new(),
            error: None,
            source_label: "Fortress M5 · XAUUSD · loading…".into(),
        }
    }
}
impl StatsState {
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
                .w(px(100.))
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
    ib_bars: usize,
    error: Option<&str>,
    source: &str,
) -> impl IntoElement {
    let root = div()
        .id("stats-scroll")
        .flex_1()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scroll()
        .child(div().text_xs().text_color(MUTED).child(source.to_string()));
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
    let table = div()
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
    root.child(kpis)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(outcomes)
                .child(extensions),
        )
        .child(table)
}
#[cfg(test)]
mod tests {
    use crate::stats_view::pct_str;
    #[test]
    fn pct_formatting() {
        assert_eq!(pct_str(0, 0), "0.0%");
        assert_eq!(pct_str(3, 4), "75.0%");
    }
}
