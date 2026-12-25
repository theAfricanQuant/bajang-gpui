//! Interactive chart drawing primitives and per-chart state.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawingTool {
    #[default]
    None,
    Box,
    Trendline,
    VLine,
    HLine,
    Measure,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawingPoint {
    pub timestamp: i64,
    pub price: f64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Drawing {
    Box { p1: DrawingPoint, p2: DrawingPoint },
    Trendline { p1: DrawingPoint, p2: DrawingPoint },
    VLine { timestamp: i64 },
    HLine { price: f64 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragHandle {
    Body,
    P1,
    P2,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrawingState {
    #[serde(skip)]
    pub tool: DrawingTool,
    #[serde(skip)]
    pub pending: Option<DrawingPoint>,
    #[serde(skip)]
    pub measured: Option<(DrawingPoint, DrawingPoint)>,
    #[serde(skip)]
    pub selected: Option<usize>,
    pub items: Vec<Drawing>,
}
impl DrawingState {
    pub fn start_or_commit_click(&mut self, tool: DrawingTool, point: DrawingPoint) {
        if !point.price.is_finite() {
            return;
        }
        self.tool = tool;
        match tool {
            DrawingTool::None => self.pending = None,
            DrawingTool::VLine => {
                self.items.push(Drawing::VLine {
                    timestamp: point.timestamp,
                });
                self.pending = None;
            }
            DrawingTool::HLine => {
                self.items.push(Drawing::HLine { price: point.price });
                self.pending = None;
            }
            DrawingTool::Box | DrawingTool::Trendline | DrawingTool::Measure => {
                if let Some(p1) = self.pending.take() {
                    if tool == DrawingTool::Measure {
                        self.measured = Some((p1, point));
                        return;
                    }
                    self.items.push(if tool == DrawingTool::Box {
                        Drawing::Box { p1, p2: point }
                    } else {
                        Drawing::Trendline { p1, p2: point }
                    });
                } else {
                    if tool == DrawingTool::Measure {
                        self.measured = None;
                    }
                    self.pending = Some(point);
                }
            }
        }
    }
    pub fn clear_active(&mut self) {
        self.items.clear();
        self.pending = None;
        self.measured = None;
        self.selected = None;
    }
    pub fn undo_last(&mut self) {
        self.items.pop();
        self.pending = None;
        if self.selected.is_some_and(|idx| idx >= self.items.len()) {
            self.selected = None;
        }
    }
}

/// Finds the topmost drawing under a pixel point. `map` converts drawing anchors to pixels.
pub fn hit_test<F, P>(
    drawings: &[Drawing],
    target: (f32, f32),
    map: F,
    price_y: P,
    x_bounds: (f32, f32),
    threshold_px: f32,
) -> Option<(usize, DragHandle)>
where
    F: Fn(DrawingPoint) -> Option<(f32, f32)>,
    P: Fn(f64) -> Option<f32>,
{
    let near = |a: (f32, f32), b: (f32, f32), t: f32| (a.0 - b.0).hypot(a.1 - b.1) <= t;
    let t = threshold_px.max(0.0);
    for (i, d) in drawings.iter().enumerate().rev() {
        match d {
            Drawing::Box { p1, p2 } | Drawing::Trendline { p1, p2 } => {
                let (Some(a), Some(b)) = (map(*p1), map(*p2)) else {
                    continue;
                };
                if near(target, a, 8.0) {
                    return Some((i, DragHandle::P1));
                }
                if near(target, b, 8.0) {
                    return Some((i, DragHandle::P2));
                }
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                let len2 = dx * dx + dy * dy;
                let u = if len2 == 0.0 {
                    0.0
                } else {
                    (((target.0 - a.0) * dx + (target.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
                };
                let dist = (target.0 - (a.0 + u * dx)).hypot(target.1 - (a.1 + u * dy));
                let body = match d {
                    Drawing::Trendline { .. } => dist <= t,
                    _ => {
                        target.0 >= a.0.min(b.0) - t
                            && target.0 <= a.0.max(b.0) + t
                            && target.1 >= a.1.min(b.1) - t
                            && target.1 <= a.1.max(b.1) + t
                    }
                };
                if body {
                    return Some((i, DragHandle::Body));
                }
            }
            Drawing::HLine { price } => {
                let Some(y) = price_y(*price) else { continue };
                if target.0 >= x_bounds.0 && target.0 <= x_bounds.1 && (target.1 - y).abs() <= 6.0 {
                    return Some((i, DragHandle::Body));
                }
            }
            Drawing::VLine { timestamp } => {
                let p = map(DrawingPoint {
                    timestamp: *timestamp,
                    price: 0.0,
                })?;
                if (target.0 - p.0).abs() <= 6.0 {
                    return Some((i, DragHandle::Body));
                }
            }
        }
    }
    None
}

pub fn apply_drag(drawing: &mut Drawing, handle: DragHandle, from: DrawingPoint, to: DrawingPoint) {
    match drawing {
        Drawing::HLine { price } => *price = to.price,
        Drawing::VLine { timestamp } => *timestamp = to.timestamp,
        Drawing::Box { p1, p2 } | Drawing::Trendline { p1, p2 } => match handle {
            DragHandle::P1 => *p1 = to,
            DragHandle::P2 => *p2 = to,
            DragHandle::Body => {
                let delta_price = to.price - from.price;
                let delta_ts = to.timestamp - from.timestamp;
                p1.timestamp = p1.timestamp.saturating_add(delta_ts);
                p2.timestamp = p2.timestamp.saturating_add(delta_ts);
                p1.price += delta_price;
                p2.price += delta_price;
            }
        },
    }
}

impl DrawingState {
    pub fn delete_selected(&mut self) {
        if let Some(i) = self.selected.take() {
            if i < self.items.len() {
                self.items.remove(i);
            }
        }
    }
}

pub fn tick_size_and_unit(symbol: &str) -> (f64, &'static str) {
    let s = symbol.to_ascii_uppercase();
    if s.starts_with("GC=") {
        (0.10, "ticks")
    } else if s.ends_with("=X") && s.contains("JPY") {
        (0.01, "pips")
    } else if s.ends_with("=X") {
        (0.0001, "pips")
    } else {
        (0.01, "ticks")
    }
}

pub fn measure_summary(
    symbol: &str,
    p1: DrawingPoint,
    p2: DrawingPoint,
    bar_delta: isize,
) -> String {
    let delta = p2.price - p1.price;
    let (tick, unit) = tick_size_and_unit(symbol);
    let count = delta / tick;
    let pct = if !p1.price.is_finite() || p1.price == 0.0 {
        0.0
    } else {
        delta / p1.price * 100.0
    };
    let seconds = p1.timestamp.abs_diff(p2.timestamp);
    let duration = if seconds >= 86_400 {
        format!("{}d", seconds / 86_400)
    } else if seconds >= 3_600 {
        format!("{}h", seconds / 3_600)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}s", seconds)
    };
    format!(
        "{delta:+.4} · {count:+.1} {unit} · {pct:+.2}% · {} bars · {duration}",
        bar_delta.unsigned_abs()
    )
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrawingStore {
    pub by_key: HashMap<String, DrawingState>,
}
impl DrawingStore {
    pub fn key(symbol: &str, timeframe: &str) -> String {
        format!("{symbol}|{timeframe}")
    }
    pub fn active(&self, symbol: &str, timeframe: &str) -> DrawingState {
        self.by_key
            .get(&Self::key(symbol, timeframe))
            .cloned()
            .unwrap_or_default()
    }
    #[allow(dead_code)]
    pub fn active_mut(&mut self, symbol: &str, timeframe: &str) -> &mut DrawingState {
        self.by_key.entry(Self::key(symbol, timeframe)).or_default()
    }
}

/// Nearest visible candle timestamp to a drawing anchor. Empty/malformed inputs safely return None.
pub fn timestamp_x(timestamp: i64, bars: &[(i64, f64)], left: f32, width: f32) -> Option<f32> {
    if bars.is_empty() || !width.is_finite() || width <= 0.0 {
        return None;
    }
    let (idx, _) = bars
        .iter()
        .enumerate()
        .min_by_key(|(_, (ts, _))| ts.abs_diff(timestamp))?;
    Some(left + (idx as f32 + 0.5) * width / bars.len() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: DrawingPoint = DrawingPoint {
        timestamp: 10,
        price: 2.0,
    };
    #[test]
    fn default_state() {
        let s = DrawingState::default();
        assert_eq!(s.tool, DrawingTool::None);
        assert!(s.items.is_empty());
        assert!(s.pending.is_none());
    }
    #[test]
    fn one_click_lines() {
        let mut s = DrawingState::default();
        s.start_or_commit_click(DrawingTool::VLine, P);
        s.start_or_commit_click(DrawingTool::HLine, P);
        assert_eq!(s.items.len(), 2);
        assert!(s.pending.is_none());
    }
    #[test]
    fn two_click_tools() {
        for t in [DrawingTool::Box, DrawingTool::Trendline] {
            let mut s = DrawingState::default();
            s.start_or_commit_click(t, P);
            assert_eq!(s.pending, Some(P));
            s.start_or_commit_click(
                t,
                DrawingPoint {
                    timestamp: 20,
                    price: 3.,
                },
            );
            assert_eq!(s.items.len(), 1);
            assert!(s.pending.is_none());
        }
    }
    #[test]
    fn undo_clear_are_key_isolated() {
        let mut store = DrawingStore::default();
        store
            .active_mut("A", "5m")
            .start_or_commit_click(DrawingTool::VLine, P);
        store
            .active_mut("A", "1h")
            .start_or_commit_click(DrawingTool::HLine, P);
        store.active_mut("A", "5m").undo_last();
        assert_eq!(store.active("A", "1h").items.len(), 1);
        store.active_mut("A", "1h").clear_active();
        assert!(store.active("A", "5m").items.is_empty());
    }
    #[test]
    fn undo_clears_pending_point() {
        let mut state = DrawingState::default();
        state.items.push(Drawing::HLine { price: 1. });
        state.selected = Some(0);
        state.undo_last();
        assert_eq!(state.selected, None);
        state.start_or_commit_click(DrawingTool::Trendline, P);
        assert_eq!(state.pending, Some(P));
        state.undo_last();
        assert!(state.pending.is_none());
    }
    #[test]
    fn safety() {
        assert_eq!(timestamp_x(1, &[], 0., 100.), None);
        let mut s = DrawingState::default();
        s.start_or_commit_click(
            DrawingTool::HLine,
            DrawingPoint {
                timestamp: 0,
                price: f64::NAN,
            },
        );
        assert!(s.items.is_empty());
    }
    #[test]
    fn tick_sizes() {
        assert_eq!(tick_size_and_unit("GC=F"), (0.1, "ticks"));
        assert_eq!(tick_size_and_unit("EURUSD=X"), (0.0001, "pips"));
        assert_eq!(tick_size_and_unit("USDJPY=X"), (0.01, "pips"));
        assert_eq!(tick_size_and_unit("SPY"), (0.01, "ticks"));
        assert_eq!(tick_size_and_unit("AAPL"), (0.01, "ticks"));
    }
    #[test]
    fn selection_hit_drag_and_delete() {
        let a = DrawingPoint {
            timestamp: 10,
            price: 2.,
        };
        let b = DrawingPoint {
            timestamp: 20,
            price: 4.,
        };
        let map = |p: DrawingPoint| Some((p.timestamp as f32 * 10., p.price as f32 * 10.));
        let mut state = DrawingState {
            items: vec![
                Drawing::HLine { price: 2. },
                Drawing::VLine { timestamp: 10 },
                Drawing::Trendline { p1: a, p2: b },
                Drawing::Box { p1: a, p2: b },
            ],
            ..Default::default()
        };
        assert_eq!(
            hit_test(
                &state.items,
                (150., 30.),
                map,
                |p| Some(p as f32 * 10.),
                (0., 300.),
                4.
            ),
            Some((3, DragHandle::Body))
        );
        assert_eq!(
            hit_test(
                &state.items,
                (200., 40.),
                map,
                |p| Some(p as f32 * 10.),
                (0., 300.),
                4.
            ),
            Some((3, DragHandle::P2))
        );
        assert_eq!(
            hit_test(
                &state.items,
                (100., 20.),
                map,
                |p| Some(p as f32 * 10.),
                (0., 300.),
                4.
            ),
            Some((3, DragHandle::P1))
        );
        assert!(hit_test(
            &state.items,
            (90., 200.),
            map,
            |p| Some(p as f32 * 10.),
            (0., 300.),
            4.
        )
        .is_none());
        assert_eq!(
            hit_test(
                &[Drawing::HLine { price: 2. }],
                (140., 20.),
                |_| None,
                |p| Some(p as f32 * 10.),
                (0., 300.),
                4.
            ),
            Some((0, DragHandle::Body))
        );
        apply_drag(
            &mut state.items[0],
            DragHandle::Body,
            a,
            DrawingPoint {
                timestamp: 15,
                price: 7.,
            },
        );
        assert_eq!(state.items[0], Drawing::HLine { price: 7. });
        apply_drag(
            &mut state.items[1],
            DragHandle::Body,
            a,
            DrawingPoint {
                timestamp: 15,
                price: 2.,
            },
        );
        assert_eq!(state.items[1], Drawing::VLine { timestamp: 15 });
        apply_drag(
            &mut state.items[3],
            DragHandle::P2,
            a,
            DrawingPoint {
                timestamp: 30,
                price: 8.,
            },
        );
        assert_eq!(
            state.items[3],
            Drawing::Box {
                p1: a,
                p2: DrawingPoint {
                    timestamp: 30,
                    price: 8.
                }
            }
        );
        state.selected = Some(1);
        state.delete_selected();
        assert_eq!(state.items.len(), 3);
        assert_eq!(state.selected, None);
    }
    #[test]
    fn measure_summary_is_signed_and_zero_safe() {
        let p = |price| DrawingPoint {
            timestamp: 0,
            price,
        };
        assert!(measure_summary("SPY", p(100.), p(101.), 3).contains("+1.00"));
        assert!(measure_summary("SPY", p(100.), p(99.), -3).contains("-1.00"));
        assert!(measure_summary("SPY", p(0.), p(1.), 3).contains("+0.00%"));
        assert!(measure_summary("SPY", p(f64::NAN), p(1.), 3).contains("+0.00%"));
        assert_eq!(tick_size_and_unit("GCO"), (0.01, "ticks"));
    }
}
