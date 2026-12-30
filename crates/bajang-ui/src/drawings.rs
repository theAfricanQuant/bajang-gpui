//! Interactive chart drawing primitives and per-chart state.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrawingTool {
    #[default]
    None,
    Drill,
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
    HLine {
        price: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_ts: Option<i64>,
    },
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
            DrawingTool::None | DrawingTool::Drill => self.pending = None,
            DrawingTool::VLine => {
                self.items.push(Drawing::VLine {
                    timestamp: point.timestamp,
                });
                self.pending = None;
            }
            DrawingTool::HLine => {
                self.items.push(Drawing::HLine {
                    price: point.price,
                    start_ts: None,
                });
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
#[cfg(test)]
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
    let map_hline = |ts: i64| {
        map(DrawingPoint {
            timestamp: ts,
            price: 0.0,
        })
        .map(|p| p.0)
    };
    hit_test_with_hline_anchor(
        drawings,
        target,
        &map,
        map_hline,
        &price_y,
        x_bounds,
        threshold_px,
    )
}

/// Variant of `hit_test` that uses a dedicated resolver for anchored `HLine`
/// start X positions so out-of-range future anchors return `None` (matching
/// the renderer) without affecting other drawing types.
pub fn hit_test_with_hline_anchor<F, H, P>(
    drawings: &[Drawing],
    target: (f32, f32),
    map: F,
    hline_start_x: H,
    price_y: P,
    x_bounds: (f32, f32),
    threshold_px: f32,
) -> Option<(usize, DragHandle)>
where
    F: Fn(DrawingPoint) -> Option<(f32, f32)>,
    H: Fn(i64) -> Option<f32>,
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
            Drawing::HLine { price, start_ts } => {
                let Some(y) = price_y(*price) else { continue };
                let left = match start_ts {
                    None => x_bounds.0,
                    Some(ts) => {
                        let Some(x) = hline_start_x(*ts) else {
                            continue;
                        };
                        x.max(x_bounds.0)
                    }
                };
                if left <= x_bounds.1
                    && target.0 >= left
                    && target.0 <= x_bounds.1
                    && (target.1 - y).abs() <= 6.0
                {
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
        Drawing::HLine { price, .. } => *price = to.price,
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

#[cfg(test)]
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

#[cfg(test)]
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

/// Format an elapsed duration in seconds cleanly across minutes, hours, and days.
pub fn format_duration(seconds: u64) -> String {
    if seconds >= 86_400 {
        let days = seconds / 86_400;
        let hours = (seconds % 86_400) / 3_600;
        if hours == 0 {
            format!("{days}d")
        } else {
            format!("{days}d {hours}h")
        }
    } else if seconds >= 3_600 {
        let hours = seconds / 3_600;
        let mins = (seconds % 3_600) / 60;
        if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        }
    } else {
        format!("{}m", seconds / 60)
    }
}

/// Returns `(step_size, unit_label, price_decimals)` for the Crosshair Ruler readout.
///
/// - JPY FX pairs (e.g. `USDJPY`, `EURJPY`, `GBPJPY`, `USDJPY=X`): `(0.01, "pips", 3)`
/// - Non-JPY 6-letter FX pairs (e.g. `EURUSD`, `GBPUSD`, `AUDUSD`, `EURUSD=X`): `(0.0001, "pips", 5)`
/// - Metals, indices, crypto, commodities, and unknown symbols: `(1.0, "pts", 2)`
pub fn ruler_unit_for_symbol(symbol: &str) -> (f64, &'static str, usize) {
    const FX_CODES: [&str; 21] = [
        "EUR", "USD", "GBP", "JPY", "AUD", "NZD", "CAD", "CHF", "SEK", "NOK", "DKK", "SGD", "HKD",
        "MXN", "ZAR", "TRY", "PLN", "HUF", "CZK", "CNH", "CNY",
    ];
    let upper = symbol.trim().to_ascii_uppercase();
    let base = upper.strip_suffix("=X").unwrap_or(&upper);
    let is_fx_pair = base.len() == 6
        && base.is_ascii()
        && FX_CODES.contains(&&base[0..3])
        && FX_CODES.contains(&&base[3..6]);
    if is_fx_pair {
        if base.contains("JPY") {
            (0.01, "pips", 3)
        } else {
            (0.0001, "pips", 5)
        }
    } else {
        (1.0, "pts", 2)
    }
}

/// Format the two-line readout displayed in the floating ruler badge pill.
pub fn format_ruler_lines(
    symbol: &str,
    p1: DrawingPoint,
    p2: DrawingPoint,
    bar_delta: isize,
) -> [String; 2] {
    let (step, unit, decimals) = ruler_unit_for_symbol(symbol);
    let (delta, pct, units) = if p1.price.is_finite() && p2.price.is_finite() {
        let d = p2.price - p1.price;
        let p = if p1.price == 0.0 {
            0.0
        } else {
            d / p1.price * 100.0
        };
        let u = if step > 0.0 { d / step } else { 0.0 };
        (d, p, u)
    } else {
        (0.0, 0.0, 0.0)
    };
    let bars = bar_delta.unsigned_abs();
    let bar_word = if bars == 1 { "bar" } else { "bars" };
    let duration = format_duration(p1.timestamp.abs_diff(p2.timestamp));
    [
        format!("{delta:+.decimals$}  ({pct:+.2}%)"),
        format!("{units:+.1} {unit} · {bars} {bar_word} · {duration}"),
    ]
}

/// Position a floating ruler badge near the cursor, flipping and clamping so it
/// never clips outside the plot area bounds (including tiny plots).
#[allow(clippy::too_many_arguments)]
pub fn clamp_ruler_badge(
    cursor_x: f32,
    cursor_y: f32,
    badge_w: f32,
    badge_h: f32,
    plot_left: f32,
    plot_top: f32,
    plot_width: f32,
    plot_height: f32,
) -> (f32, f32) {
    const PAD: f32 = 4.0;
    const OFFSET_X: f32 = 12.0;
    const OFFSET_Y: f32 = 10.0;
    let right = plot_left + plot_width - PAD;
    let top = plot_top + PAD;
    let mut x = cursor_x + OFFSET_X;
    if x + badge_w > right {
        x = cursor_x - badge_w - OFFSET_X;
    }
    let mut y = cursor_y - badge_h - OFFSET_Y;
    if y < top {
        y = cursor_y + OFFSET_Y;
    }
    let min_x = plot_left + PAD;
    let max_x = (plot_left + plot_width - badge_w - PAD).max(min_x);
    let min_y = plot_top + PAD;
    let max_y = (plot_top + plot_height - badge_h - PAD).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawingAction {
    Undo,
    Redo,
    Clear,
}

const MAX_UNDO_HISTORY: usize = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DrawingStore {
    pub by_key: HashMap<String, DrawingState>,
    #[serde(skip)]
    undo_stack: HashMap<String, Vec<Vec<Drawing>>>,
    #[serde(skip)]
    redo_stack: HashMap<String, Vec<Vec<Drawing>>>,
}
impl DrawingStore {
    /// Drawings are keyed per symbol so they persist across timeframe switches.
    pub fn key(symbol: &str) -> String {
        symbol.to_string()
    }
    pub fn active(&self, symbol: &str) -> DrawingState {
        self.by_key
            .get(&Self::key(symbol))
            .cloned()
            .unwrap_or_default()
    }
    #[allow(dead_code)]
    pub fn active_mut(&mut self, symbol: &str) -> &mut DrawingState {
        self.by_key.entry(Self::key(symbol)).or_default()
    }
    /// Record a pre-mutation snapshot for `symbol` and clear its redo stack.
    pub fn record_undo_snapshot(&mut self, symbol: &str, before: Vec<Drawing>) {
        let key = Self::key(symbol);
        let stack = self.undo_stack.entry(key.clone()).or_default();
        if stack.len() >= MAX_UNDO_HISTORY {
            stack.remove(0);
        }
        stack.push(before);
        if let Some(redo) = self.redo_stack.get_mut(&key) {
            redo.clear();
        }
    }
    /// True when `symbol` has an undo step available (history snapshot, drawing, or pending anchor).
    pub fn can_undo(&self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        self.undo_stack.get(&key).is_some_and(|s| !s.is_empty())
            || self
                .by_key
                .get(&key)
                .is_some_and(|s| !s.items.is_empty() || s.pending.is_some())
    }
    /// True when `symbol` has an undone step available to redo.
    pub fn can_redo(&self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        self.redo_stack.get(&key).is_some_and(|s| !s.is_empty())
    }
    /// Apply a drawing click for `symbol`. Returns `true` when an item was committed.
    pub fn start_or_commit_click(
        &mut self,
        symbol: &str,
        tool: DrawingTool,
        point: DrawingPoint,
    ) -> bool {
        let key = Self::key(symbol);
        let before = self
            .by_key
            .get(&key)
            .map(|s| s.items.clone())
            .unwrap_or_default();
        let state = self.by_key.entry(key).or_default();
        state.start_or_commit_click(tool, point);
        let committed = state.items.len() > before.len();
        if committed {
            self.record_undo_snapshot(symbol, before);
        }
        committed
    }
    /// Undo the last drawing mutation for `symbol`, pushing the undone state onto its redo stack.
    /// Returns `true` when state changed.
    pub fn undo(&mut self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        if let Some(prev) = self.undo_stack.get_mut(&key).and_then(Vec::pop) {
            let state = self.by_key.entry(key.clone()).or_default();
            let current = std::mem::replace(&mut state.items, prev);
            state.pending = None;
            if state.selected.is_some_and(|idx| idx >= state.items.len()) {
                state.selected = None;
            }
            let redo = self.redo_stack.entry(key).or_default();
            if redo.len() >= MAX_UNDO_HISTORY {
                redo.remove(0);
            }
            redo.push(current);
            return true;
        }
        let Some(state) = self.by_key.get_mut(&key) else {
            return false;
        };
        if !state.items.is_empty() {
            let current = state.items.clone();
            state.undo_last();
            let redo = self.redo_stack.entry(key).or_default();
            if redo.len() >= MAX_UNDO_HISTORY {
                redo.remove(0);
            }
            redo.push(current);
            return true;
        }
        if state.pending.take().is_some() {
            return true;
        }
        false
    }
    /// Redo the most recently undone drawing state for `symbol`, pushing current back onto undo.
    /// Returns `true` when state changed.
    pub fn redo(&mut self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        let Some(next) = self.redo_stack.get_mut(&key).and_then(Vec::pop) else {
            return false;
        };
        let state = self.by_key.entry(key.clone()).or_default();
        let current = std::mem::replace(&mut state.items, next);
        state.pending = None;
        if state.selected.is_some_and(|idx| idx >= state.items.len()) {
            state.selected = None;
        }
        let undo = self.undo_stack.entry(key).or_default();
        if undo.len() >= MAX_UNDO_HISTORY {
            undo.remove(0);
        }
        undo.push(current);
        true
    }
    /// Clear all drawings for `symbol`. Records undo and clears redo when items existed.
    pub fn clear(&mut self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        let Some(state) = self.by_key.get_mut(&key) else {
            return false;
        };
        if !state.items.is_empty() {
            let before = state.items.clone();
            state.clear_active();
            self.record_undo_snapshot(symbol, before);
            return true;
        }
        let had_ephemeral =
            state.pending.is_some() || state.measured.is_some() || state.selected.is_some();
        state.clear_active();
        had_ephemeral
    }
    /// Delete the selected drawing for `symbol`. Records undo and clears redo when removed.
    pub fn delete_selected(&mut self, symbol: &str) -> bool {
        let key = Self::key(symbol);
        let Some(state) = self.by_key.get_mut(&key) else {
            return false;
        };
        let can_delete = state.selected.is_some_and(|i| i < state.items.len());
        if !can_delete {
            state.selected = None;
            return false;
        }
        let before = state.items.clone();
        state.delete_selected();
        self.record_undo_snapshot(symbol, before);
        true
    }
    /// Migrate legacy `"symbol|timeframe"` keys to `"symbol"`, merging items
    /// deterministically and clearing ephemeral state.
    pub fn migrate_legacy_keys(&mut self) {
        if !self.by_key.keys().any(|k| k.contains('|')) {
            return;
        }
        let mut entries: Vec<(String, DrawingState)> = self.by_key.drain().collect();
        // Sort so plain symbol keys are processed first, then legacy keys deterministically.
        entries.sort_by(|(a, _), (b, _)| (a.contains('|'), a).cmp(&(b.contains('|'), b)));
        for (raw_key, mut state) in entries {
            state.pending = None;
            state.measured = None;
            state.selected = None;
            let symbol = raw_key.split('|').next().unwrap_or(&raw_key).to_string();
            let dest = self.by_key.entry(symbol).or_default();
            for item in state.items {
                if !dest.items.contains(&item) {
                    dest.items.push(item);
                }
            }
        }
    }
}

/// Binary-search for the bar index whose timestamp is nearest to `timestamp`.
/// Assumes `bars` is sorted ascending by timestamp. Returns `None` if empty.
pub fn timestamp_to_bar_index(timestamp: i64, bars: &[(i64, f64)]) -> Option<usize> {
    if bars.is_empty() {
        return None;
    }
    let pos = bars.partition_point(|(ts, _)| *ts < timestamp);
    if pos == 0 {
        Some(0)
    } else if pos >= bars.len() {
        Some(bars.len() - 1)
    } else {
        let prev_diff = bars[pos - 1].0.abs_diff(timestamp);
        let curr_diff = bars[pos].0.abs_diff(timestamp);
        if prev_diff <= curr_diff {
            Some(pos - 1)
        } else {
            Some(pos)
        }
    }
}

/// Returns true if `timestamp` falls within the visible bars span (with a half-bar margin).
pub fn timestamp_in_range(timestamp: i64, bars: &[(i64, f64)]) -> bool {
    let (Some(&(first, _)), Some(&(last, _))) = (bars.first(), bars.last()) else {
        return false;
    };
    let half_step = if bars.len() >= 2 {
        (last.saturating_sub(first) / (bars.len() as i64 - 1)).max(1) / 2
    } else {
        0
    };
    timestamp >= first.saturating_sub(half_step) && timestamp <= last.saturating_add(half_step)
}

/// Nearest visible candle timestamp to a drawing anchor. Empty/malformed inputs safely return None.
pub fn timestamp_x(timestamp: i64, bars: &[(i64, f64)], left: f32, width: f32) -> Option<f32> {
    if bars.is_empty() || !width.is_finite() || width <= 0.0 {
        return None;
    }
    let idx = timestamp_to_bar_index(timestamp, bars)?;
    Some(left + (idx as f32 + 0.5) * width / bars.len() as f32)
}

/// Shared start-X resolver for `HLine` rendering and hit-testing:
/// - `start_ts == None`: full-width line starting at `left`.
/// - `start_ts == Some(ts)` earlier than first bar: clamped to `left`.
/// - `start_ts == Some(ts)` beyond the last visible bar (plus one step): `None`.
/// - Otherwise: bar center X for `ts`.
pub fn hline_ray_start_x(
    start_ts: Option<i64>,
    bars: &[(i64, f64)],
    left: f32,
    width: f32,
) -> Option<f32> {
    let Some(ts) = start_ts else {
        return Some(left);
    };
    let (Some(&(first, _)), Some(&(last, _))) = (bars.first(), bars.last()) else {
        return None;
    };
    let step = if bars.len() >= 2 {
        (last.saturating_sub(first) / (bars.len() as i64 - 1)).max(1)
    } else {
        300
    };
    if ts < first {
        Some(left)
    } else if ts >= last.saturating_add(step) {
        None
    } else {
        timestamp_x(ts, bars, left, width)
    }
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
            .active_mut("XAUUSD")
            .start_or_commit_click(DrawingTool::VLine, P);
        store
            .active_mut("US500")
            .start_or_commit_click(DrawingTool::HLine, P);
        store.active_mut("XAUUSD").undo_last();
        assert_eq!(store.active("US500").items.len(), 1);
        store.active_mut("US500").clear_active();
        assert!(store.active("XAUUSD").items.is_empty());
    }
    #[test]
    fn migrate_legacy_keys_merges_per_symbol_and_isolates_tickers() {
        let mut store = DrawingStore::default();
        let hline = Drawing::HLine {
            price: 2500.0,
            start_ts: None,
        };
        let vline = Drawing::VLine { timestamp: 1_800 };
        let us_hline = Drawing::HLine {
            price: 5800.0,
            start_ts: None,
        };
        store.by_key.insert(
            "XAUUSD|5m".into(),
            DrawingState {
                items: vec![hline.clone(), vline.clone()],
                ..Default::default()
            },
        );
        store.by_key.insert(
            "XAUUSD|15m".into(),
            DrawingState {
                items: vec![hline.clone()], // duplicate should be deduped
                ..Default::default()
            },
        );
        store.by_key.insert(
            "US500|1h".into(),
            DrawingState {
                items: vec![us_hline.clone()],
                ..Default::default()
            },
        );
        store.migrate_legacy_keys();
        assert_eq!(store.by_key.len(), 2);
        assert_eq!(store.active("XAUUSD").items, vec![hline, vline]);
        assert_eq!(store.active("US500").items, vec![us_hline]);
        assert!(!store.by_key.contains_key("XAUUSD|5m"));
    }
    #[test]
    fn timestamp_projection_maps_5m_anchor_across_higher_timeframes() {
        // Drawing placed at 10:15 (ts = 600 + 900 = 1500) on 5m
        let ts_5m = 900; // 15m into hour
        let bars_15m: Vec<(i64, f64)> = (0..8).map(|i| (i * 900, 100.0)).collect();
        let bars_1h: Vec<(i64, f64)> = (0..4).map(|i| (i * 3600, 100.0)).collect();
        let bars_4h: Vec<(i64, f64)> = (0..3).map(|i| (i * 14400, 100.0)).collect();

        assert_eq!(timestamp_to_bar_index(ts_5m, &bars_15m), Some(1));
        assert_eq!(timestamp_to_bar_index(ts_5m, &bars_1h), Some(0));
        assert_eq!(timestamp_to_bar_index(ts_5m, &bars_4h), Some(0));

        // Clamping off-screen left / right
        assert_eq!(timestamp_to_bar_index(-5000, &bars_1h), Some(0));
        assert_eq!(timestamp_to_bar_index(999_999, &bars_1h), Some(3));
        assert!(!timestamp_in_range(-5000, &bars_1h));
        assert!(!timestamp_in_range(999_999, &bars_1h));
        assert!(timestamp_in_range(ts_5m, &bars_1h));

        let x = timestamp_x(ts_5m, &bars_15m, 0.0, 800.0).unwrap();
        assert!((x - 150.0).abs() < 1e-3);
    }
    #[test]
    fn undo_clears_pending_point() {
        let mut state = DrawingState::default();
        state.items.push(Drawing::HLine {
            price: 1.,
            start_ts: None,
        });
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
                Drawing::HLine {
                    price: 2.,
                    start_ts: None,
                },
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
                &[Drawing::HLine {
                    price: 2.,
                    start_ts: None,
                }],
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
        assert_eq!(
            state.items[0],
            Drawing::HLine {
                price: 7.,
                start_ts: None,
            }
        );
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
    #[test]
    fn ruler_unit_for_symbol_handles_fx_metals_and_indices() {
        assert_eq!(ruler_unit_for_symbol("USDJPY"), (0.01, "pips", 3));
        assert_eq!(ruler_unit_for_symbol("EURJPY"), (0.01, "pips", 3));
        assert_eq!(ruler_unit_for_symbol("GBPJPY"), (0.01, "pips", 3));
        assert_eq!(ruler_unit_for_symbol("USDJPY=X"), (0.01, "pips", 3));

        assert_eq!(ruler_unit_for_symbol("EURUSD"), (0.0001, "pips", 5));
        assert_eq!(ruler_unit_for_symbol("GBPUSD"), (0.0001, "pips", 5));
        assert_eq!(ruler_unit_for_symbol("AUDUSD"), (0.0001, "pips", 5));
        assert_eq!(ruler_unit_for_symbol("USDCAD"), (0.0001, "pips", 5));
        assert_eq!(ruler_unit_for_symbol("EURUSD=X"), (0.0001, "pips", 5));

        assert_eq!(ruler_unit_for_symbol("XAUUSD"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("XAUUSD=X"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("XAGUSD"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("XAGUSD=X"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("US500"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("JP225"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("BTCUSD"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("BTCUSD=X"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("FOO=X"), (1.0, "pts", 2));
        assert_eq!(ruler_unit_for_symbol("UNKNOWN"), (1.0, "pts", 2));
    }

    #[test]
    fn format_duration_formats_m_h_d() {
        assert_eq!(format_duration(0), "0m");
        assert_eq!(format_duration(45), "0m");
        assert_eq!(format_duration(45 * 60), "45m");
        assert_eq!(format_duration(3_600), "1h");
        assert_eq!(format_duration(3_600 + 30 * 60), "1h 30m");
        assert_eq!(format_duration(86_400), "1d");
        assert_eq!(format_duration(2 * 86_400 + 4 * 3_600), "2d 4h");
    }

    #[test]
    fn format_ruler_lines_is_ticker_aware_and_nan_safe() {
        let p = |ts, price| DrawingPoint {
            timestamp: ts,
            price,
        };
        let jpy = format_ruler_lines("USDJPY", p(0, 150.000), p(5_400, 150.443), 18);
        assert_eq!(jpy[0], "+0.443  (+0.30%)");
        assert_eq!(jpy[1], "+44.3 pips · 18 bars · 1h 30m");

        let eur = format_ruler_lines("EURUSD", p(0, 1.10000), p(300, 1.09675), -1);
        assert_eq!(eur[0], "-0.00325  (-0.30%)");
        assert_eq!(eur[1], "-32.5 pips · 1 bar · 5m");

        let gold = format_ruler_lines("XAUUSD", p(0, 2000.00), p(0, 2044.30), 0);
        assert_eq!(gold[0], "+44.30  (+2.21%)");
        assert_eq!(gold[1], "+44.3 pts · 0 bars · 0m");

        let nan = format_ruler_lines("US500", p(0, f64::NAN), p(600, 5000.0), 2);
        assert_eq!(nan[0], "+0.00  (+0.00%)");
        assert_eq!(nan[1], "+0.0 pts · 2 bars · 10m");
    }

    #[test]
    fn clamp_ruler_badge_stays_inside_plot_bounds() {
        // Right edge: flips left and stays within plot
        let (x, y) = clamp_ruler_badge(490.0, 200.0, 160.0, 36.0, 0.0, 0.0, 500.0, 300.0);
        assert!(x >= 4.0 && x + 160.0 <= 496.0, "x={x}");
        assert!(y >= 4.0 && y + 36.0 <= 296.0, "y={y}");

        // Top edge: flips below cursor
        let (x, y) = clamp_ruler_badge(200.0, 10.0, 160.0, 36.0, 0.0, 0.0, 500.0, 300.0);
        assert!(x >= 4.0 && x + 160.0 <= 496.0, "x={x}");
        assert!(y >= 4.0 && y + 36.0 <= 296.0, "y={y}");

        // Bottom edge: clamped up inside plot
        let (x, y) = clamp_ruler_badge(200.0, 295.0, 160.0, 36.0, 0.0, 0.0, 500.0, 300.0);
        assert!(x >= 4.0 && x + 160.0 <= 496.0, "x={x}");
        assert!(y >= 4.0 && y + 36.0 <= 296.0, "y={y}");

        // Tiny plot: gracefully pinned to min corner
        let (x, y) = clamp_ruler_badge(20.0, 20.0, 160.0, 36.0, 10.0, 10.0, 40.0, 20.0);
        assert_eq!((x, y), (14.0, 14.0));
    }

    #[test]
    fn legacy_hline_without_start_ts_deserializes() {
        let json = r#"{"HLine":{"price":2512.5}}"#;
        let parsed: Drawing = serde_json::from_str(json).expect("legacy HLine deserializes");
        assert_eq!(
            parsed,
            Drawing::HLine {
                price: 2512.5,
                start_ts: None,
            }
        );
        let anchored = Drawing::HLine {
            price: 2512.5,
            start_ts: Some(1_700_000_000),
        };
        let encoded = serde_json::to_string(&anchored).unwrap();
        let roundtrip: Drawing = serde_json::from_str(&encoded).unwrap();
        assert_eq!(roundtrip, anchored);
    }
    #[test]
    fn anchored_hline_future_start_ts_returns_no_hit() {
        let bars: Vec<(i64, f64)> = (0..10).map(|i| (1_000 + i * 300, 100.0)).collect();
        let future_ts = 1_000 + 20 * 300;
        let past_ts = 500;
        let inside_ts = 1_000 + 5 * 300;

        assert_eq!(hline_ray_start_x(Some(future_ts), &bars, 10.0, 200.0), None);
        assert_eq!(
            hline_ray_start_x(Some(past_ts), &bars, 10.0, 200.0),
            Some(10.0)
        );
        let inside_x = hline_ray_start_x(Some(inside_ts), &bars, 10.0, 200.0).unwrap();

        let future_hline = [Drawing::HLine {
            price: 100.0,
            start_ts: Some(future_ts),
        }];
        let map = |p: DrawingPoint| {
            let x = timestamp_x(p.timestamp, &bars, 10.0, 200.0)?;
            Some((x, p.price as f32))
        };
        let map_hline = |ts: i64| hline_ray_start_x(Some(ts), &bars, 10.0, 200.0);

        // Future anchor is suppressed (no hit even at the rightmost bar).
        assert!(hit_test_with_hline_anchor(
            &future_hline,
            (200.0, 100.0),
            map,
            map_hline,
            |p| Some(p as f32),
            (10.0, 210.0),
            6.0,
        )
        .is_none());

        // Inside anchor hits only to the right of its start X.
        let inside_hline = [Drawing::HLine {
            price: 100.0,
            start_ts: Some(inside_ts),
        }];
        assert!(hit_test_with_hline_anchor(
            &inside_hline,
            (inside_x - 20.0, 100.0),
            map,
            map_hline,
            |p| Some(p as f32),
            (10.0, 210.0),
            6.0,
        )
        .is_none());
        assert_eq!(
            hit_test_with_hline_anchor(
                &inside_hline,
                (inside_x + 20.0, 100.0),
                map,
                map_hline,
                |p| Some(p as f32),
                (10.0, 210.0),
                6.0,
            ),
            Some((0, DragHandle::Body))
        );

        // Failed timestamp mapping does not fall back to full plot for anchored HLine.
        assert!(hit_test(
            &future_hline,
            (50.0, 100.0),
            |_| None,
            |p| Some(p as f32),
            (10.0, 210.0),
            6.0,
        )
        .is_none());
    }
    #[test]
    fn undo_and_redo_round_trip_multiple_steps() {
        let mut store = DrawingStore::default();
        let sym = "XAUUSD";
        let p2 = DrawingPoint {
            timestamp: 20,
            price: 3.0,
        };
        let p3 = DrawingPoint {
            timestamp: 30,
            price: 4.0,
        };

        assert!(!store.can_undo(sym));
        assert!(!store.can_redo(sym));
        assert!(!store.undo(sym));
        assert!(!store.redo(sym));

        assert!(store.start_or_commit_click(sym, DrawingTool::VLine, P));
        assert!(store.start_or_commit_click(sym, DrawingTool::HLine, p2));
        assert!(!store.start_or_commit_click(sym, DrawingTool::Trendline, P));
        assert!(store.start_or_commit_click(sym, DrawingTool::Trendline, p3));
        assert_eq!(store.active(sym).items.len(), 3);
        let full = store.active(sym).items.clone();

        // Undo all three steps.
        assert!(store.undo(sym));
        assert_eq!(store.active(sym).items.len(), 2);
        assert!(store.can_redo(sym));
        assert!(store.undo(sym));
        assert_eq!(store.active(sym).items.len(), 1);
        assert!(store.undo(sym));
        assert!(store.active(sym).items.is_empty());
        assert!(!store.can_undo(sym));
        assert!(!store.undo(sym));

        // Redo all three steps back to exact original drawings.
        assert!(store.redo(sym));
        assert_eq!(store.active(sym).items.len(), 1);
        assert!(store.redo(sym));
        assert_eq!(store.active(sym).items.len(), 2);
        assert!(store.redo(sym));
        assert_eq!(store.active(sym).items, full);
        assert!(!store.can_redo(sym));
        assert!(!store.redo(sym));
    }
    #[test]
    fn new_mutation_after_undo_clears_redo_stack() {
        let mut store = DrawingStore::default();
        let sym = "US500";
        let p2 = DrawingPoint {
            timestamp: 25,
            price: 5800.0,
        };

        // Add -> undo -> add clears redo
        assert!(store.start_or_commit_click(sym, DrawingTool::VLine, P));
        assert!(store.undo(sym));
        assert!(store.can_redo(sym));
        assert!(store.start_or_commit_click(sym, DrawingTool::HLine, p2));
        assert!(!store.can_redo(sym));
        assert!(!store.redo(sym));

        // Delete -> undo -> redo restores deleted drawing
        store.active_mut(sym).selected = Some(0);
        assert!(store.delete_selected(sym));
        assert!(store.active(sym).items.is_empty());
        assert!(store.undo(sym));
        assert_eq!(store.active(sym).items.len(), 1);
        assert!(store.redo(sym));
        assert!(store.active(sym).items.is_empty());

        // Clear -> undo restores all items -> new snapshot clears redo
        assert!(store.undo(sym));
        assert!(store.clear(sym));
        assert!(store.active(sym).items.is_empty());
        assert!(store.undo(sym));
        assert_eq!(store.active(sym).items.len(), 1);
        assert!(store.can_redo(sym));
        let before = store.active(sym).items.clone();
        store.active_mut(sym).items.push(Drawing::VLine { timestamp: 99 });
        store.record_undo_snapshot(sym, before);
        assert!(!store.can_redo(sym));
    }
    #[test]
    fn undo_and_redo_are_isolated_per_symbol() {
        let mut store = DrawingStore::default();
        let p2 = DrawingPoint {
            timestamp: 20,
            price: 5000.0,
        };
        assert!(store.start_or_commit_click("XAUUSD", DrawingTool::VLine, P));
        assert!(store.start_or_commit_click("US500", DrawingTool::HLine, p2));

        assert!(store.undo("XAUUSD"));
        assert!(store.active("XAUUSD").items.is_empty());
        assert!(store.can_redo("XAUUSD"));
        assert_eq!(store.active("US500").items.len(), 1);
        assert!(!store.can_redo("US500"));
        assert!(!store.redo("US500"));

        assert!(store.undo("US500"));
        assert!(store.active("US500").items.is_empty());
        assert!(store.redo("XAUUSD"));
        assert_eq!(store.active("XAUUSD").items.len(), 1);
        assert!(store.active("US500").items.is_empty());
    }
}
