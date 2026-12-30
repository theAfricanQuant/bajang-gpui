//! Ephemeral HTF candle drill-down state and pure geometry/framing helpers
//! for the Manual Chart.

use bajang_data::{Bar, Timeframe};

use crate::drawings::{Drawing, DrawingStore};

/// Duration of one candle in seconds for a given `Timeframe`.
pub fn timeframe_secs(tf: Timeframe) -> i64 {
    match tf {
        Timeframe::M5 => 300,
        Timeframe::M15 => 900,
        Timeframe::H1 => 3_600,
        Timeframe::H4 => 14_400,
        Timeframe::D1 => 86_400,
    }
}

/// Compact uppercase label used in drill overlays, tags, and breadcrumbs.
pub fn timeframe_badge(tf: Timeframe) -> &'static str {
    match tf {
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1H",
        Timeframe::H4 => "4H",
        Timeframe::D1 => "1D",
    }
}

/// Whether the user can drill down to a lower timeframe from `tf`.
pub fn can_drill_from(tf: Timeframe) -> bool {
    tf != Timeframe::M5
}

/// All supported timeframes strictly lower than `tf`, in ascending order.
pub fn lower_timeframes(tf: Timeframe) -> &'static [Timeframe] {
    match tf {
        Timeframe::M5 => &[],
        Timeframe::M15 => &[Timeframe::M5],
        Timeframe::H1 => &[Timeframe::M5, Timeframe::M15],
        Timeframe::H4 => &[Timeframe::M5, Timeframe::M15, Timeframe::H1],
        Timeframe::D1 => &[Timeframe::M5, Timeframe::M15, Timeframe::H1, Timeframe::H4],
    }
}

/// Actions dispatched by the Manual Chart breadcrumb drill bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrillAction {
    Back,
    SwitchTf(Timeframe),
    PinHL,
    Clear,
}

/// Ephemeral drill-down context stored on `ChartState` (separate from
/// persistent `DrawingStore` so clicking candles never pollutes saved drawings).
#[derive(Debug, Clone, PartialEq)]
pub struct DrillContext {
    pub symbol: String,
    pub source_tf: Timeframe,
    pub source_open_ts: i64,
    pub source_close_ts: i64,
    pub high: f64,
    pub low: f64,
    pub prev_visible_count: usize,
    pub prev_offset_from_end: usize,
    pub pinned: bool,
}

impl DrillContext {
    /// Construct a `DrillContext` from a selected HTF candle. Returns `None`
    /// when already on the lowest timeframe (`5m`) or when the bar prices are
    /// non-finite.
    pub fn from_bar(
        symbol: impl Into<String>,
        source_tf: Timeframe,
        bar: Bar,
        prev_visible_count: usize,
        prev_offset_from_end: usize,
    ) -> Option<Self> {
        if !can_drill_from(source_tf) || !bar.high.is_finite() || !bar.low.is_finite() {
            return None;
        }
        let open_ts = bar.timestamp;
        let close_ts = open_ts.saturating_add(timeframe_secs(source_tf));
        Some(Self {
            symbol: symbol.into(),
            source_tf,
            source_open_ts: open_ts,
            source_close_ts: close_ts,
            high: bar.high.max(bar.low),
            low: bar.low.min(bar.high),
            prev_visible_count,
            prev_offset_from_end,
            pinned: false,
        })
    }

    /// True when this context should be displayed for `(symbol, current_tf)`.
    pub fn matches_chart(&self, symbol: &str, current_tf: Timeframe) -> bool {
        self.symbol == symbol && timeframe_secs(current_tf) < timeframe_secs(self.source_tf)
    }

    /// Human-readable range label for the breadcrumb strip.
    pub fn range_label(&self) -> String {
        let start = crate::chart::format_timestamp(self.source_open_ts, self.source_tf);
        let end = crate::chart::format_timestamp(self.source_close_ts, self.source_tf);
        if self.source_tf == Timeframe::D1 {
            start
        } else {
            format!("{start} – {end}")
        }
    }
}

/// Compact hover tooltip label shown while hovering a candle in `Drill` mode.
pub fn format_drill_tooltip(source_tf: Timeframe, target_tf: Timeframe, open_ts: i64) -> String {
    format!(
        "Drill {} → {} · {}",
        timeframe_badge(source_tf),
        timeframe_badge(target_tf),
        crate::chart::format_timestamp(open_ts, source_tf),
    )
}

/// Compute `(visible_count, offset_from_end)` so `[open_ts, close_ts)` sits on
/// the left side of the plot with ~1–2x that window width of subsequent bars
/// visible to the right, gracefully clamped to available data.
pub fn frame_viewport_for_drill(
    bars: &[Bar],
    open_ts: i64,
    close_ts: i64,
    target_tf: Timeframe,
    min_visible: usize,
    max_visible: usize,
) -> (usize, usize) {
    let min_v = min_visible.max(1);
    let max_v = max_visible.max(min_v);
    if bars.is_empty() {
        return (min_v, 0);
    }
    let total = bars.len();
    let start_idx = bars.partition_point(|b| b.timestamp < open_ts).min(total - 1);
    let end_idx = bars.partition_point(|b| b.timestamp < close_ts);
    let actual_span = end_idx.saturating_sub(start_idx);
    let tf_secs = timeframe_secs(target_tf).max(1);
    let est_span = (close_ts.saturating_sub(open_ts) / tf_secs).max(1) as usize;
    let span = if actual_span > 0 {
        actual_span
    } else {
        est_span
    };

    // Place the HTF window on the left with ~1.5x its width of follow-through bars.
    let left_pad = (span / 12).clamp(2, 6).min(start_idx);
    let desired_start = start_idx - left_pad;
    let desired_visible = (span.saturating_mul(5) / 2 + left_pad).clamp(min_v, max_v);
    let visible_count = desired_visible.min(total).max(1);
    let desired_end = (desired_start + visible_count).min(total);
    let offset_from_end = total.saturating_sub(desired_end);

    (visible_count.max(min_v.min(total)), offset_from_end)
}

/// Pin the active drill candle's High and Low into `DrawingStore` as permanent
/// horizontal lines for the drill symbol. Returns `true` if newly pinned.
pub fn pin_hl_to_store(store: &mut DrawingStore, ctx: &mut DrillContext) -> bool {
    if ctx.pinned || !ctx.high.is_finite() || !ctx.low.is_finite() {
        return false;
    }
    let state = store.active_mut(&ctx.symbol);
    let h = Drawing::HLine {
        price: ctx.high,
        start_ts: Some(ctx.source_open_ts),
    };
    let l = Drawing::HLine {
        price: ctx.low,
        start_ts: Some(ctx.source_open_ts),
    };
    if !state.items.contains(&h) {
        state.items.push(h);
    }
    if !state.items.contains(&l) {
        state.items.push(l);
    }
    ctx.pinned = true;
    true
}

/// Pixel horizontal span `(band_left, band_right, ray_start_x)` for the HTF
/// window `[open_ts, close_ts)` against the currently visible bars.
/// Returns `None` if the plot is too small or the window falls completely
/// outside loaded visible bar bounds.
pub fn band_x_span(
    visible_bars: &[Bar],
    open_ts: i64,
    close_ts: i64,
    plot_left: f32,
    plot_width: f32,
) -> Option<(f32, f32, f32)> {
    if visible_bars.is_empty()
        || !plot_left.is_finite()
        || !plot_width.is_finite()
        || plot_width < 20.0
    {
        return None;
    }
    let first_ts = visible_bars.first()?.timestamp;
    let last_ts = visible_bars.last()?.timestamp;
    let step_secs = if visible_bars.len() >= 2 {
        (last_ts.saturating_sub(first_ts) / (visible_bars.len() as i64 - 1)).max(1)
    } else {
        300
    };
    let last_close_ts = last_ts.saturating_add(step_secs);
    // Completely outside visible range -> skip cleanly.
    if close_ts <= first_ts || open_ts >= last_close_ts {
        return None;
    }
    let n = visible_bars.len();
    let slot_w = plot_width / n as f32;
    let start_idx = visible_bars.partition_point(|b| b.timestamp < open_ts);
    let end_idx = visible_bars.partition_point(|b| b.timestamp < close_ts);
    let clamped_start = start_idx.min(n - 1);
    let clamped_end = end_idx.max(clamped_start + 1).min(n);

    let plot_right = plot_left + plot_width;
    let band_left = (plot_left + clamped_start as f32 * slot_w).clamp(plot_left, plot_right);
    let band_right = (plot_left + clamped_end as f32 * slot_w).clamp(band_left, plot_right);
    let ray_start_x = if open_ts < first_ts {
        plot_left
    } else {
        band_left
    };
    Some((band_left, band_right, ray_start_x))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_bars(start_ts: i64, step: i64, count: usize) -> Vec<Bar> {
        (0..count)
            .map(|i| {
                let p = 100.0 + i as f64 * 0.5;
                Bar {
                    timestamp: start_ts + i as i64 * step,
                    open: p,
                    high: p + 1.0,
                    low: p - 1.0,
                    close: p + 0.25,
                    volume: 10.0,
                }
            })
            .collect()
    }

    #[test]
    fn cannot_drill_from_m5() {
        let bar = mk_bars(1_000, 300, 1)[0];
        assert!(!can_drill_from(Timeframe::M5));
        assert!(DrillContext::from_bar("XAUUSD", Timeframe::M5, bar, 100, 0).is_none());
        assert!(lower_timeframes(Timeframe::M5).is_empty());
    }

    #[test]
    fn drill_context_window_calculation() {
        let bar = Bar {
            timestamp: 1_700_000_000,
            open: 2000.0,
            high: 2025.5,
            low: 1995.25,
            close: 2018.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::H4, bar, 180, 12).unwrap();
        assert_eq!(ctx.source_open_ts, 1_700_000_000);
        assert_eq!(ctx.source_close_ts, 1_700_000_000 + 14_400);
        assert_eq!(ctx.high, 2025.5);
        assert_eq!(ctx.low, 1995.25);
        assert_eq!(ctx.prev_visible_count, 180);
        assert_eq!(ctx.prev_offset_from_end, 12);
        assert!(!ctx.pinned);
        assert_eq!(
            lower_timeframes(Timeframe::H4),
            &[Timeframe::M5, Timeframe::M15, Timeframe::H1]
        );
    }

    #[test]
    fn frame_viewport_positions_window_left_and_clamps() {
        // 300 M5 bars (25 hours). Pick a 4H bar starting at bar #100 (48 M5 bars wide).
        let base = 1_700_000_000;
        let bars = mk_bars(base, 300, 300);
        let open_ts = bars[100].timestamp;
        let close_ts = open_ts + 14_400;
        let (vis, offset) = frame_viewport_for_drill(&bars, open_ts, close_ts, Timeframe::M5, 12, 400);
        let end = bars.len() - offset;
        let start = end.saturating_sub(vis);
        // Window starts near the left edge with a small left pad.
        assert!(start <= 100 && 100 - start <= 6);
        // Follow-through bars extend past close_ts (~1.5x window width).
        assert!(end > 148 + 40);
        assert!((12..=400).contains(&vis));

        // Edge case: window at very end clamps cleanly to bars.len().
        let late_open = bars[280].timestamp;
        let (vis_late, off_late) =
            frame_viewport_for_drill(&bars, late_open, late_open + 14_400, Timeframe::M5, 12, 400);
        assert_eq!(off_late, 0);
        assert!(vis_late >= 12 && vis_late <= bars.len());

        // Empty dataset is safe.
        assert_eq!(
            frame_viewport_for_drill(&[], open_ts, close_ts, Timeframe::M5, 12, 400),
            (12, 0)
        );
    }

    #[test]
    fn pin_hl_adds_lines_to_store_and_prevents_duplicates() {
        let mut store = DrawingStore::default();
        let bar = Bar {
            timestamp: 1_700_000_000,
            open: 3600.0,
            high: 3612.40,
            low: 3568.10,
            close: 3590.0,
            volume: 50.0,
        };
        let mut ctx = DrillContext::from_bar("XAUUSD", Timeframe::H4, bar, 120, 5).unwrap();
        assert!(pin_hl_to_store(&mut store, &mut ctx));
        assert!(ctx.pinned);
        assert_eq!(
            store.active("XAUUSD").items,
            vec![
                Drawing::HLine {
                    price: 3612.40,
                    start_ts: Some(1_700_000_000),
                },
                Drawing::HLine {
                    price: 3568.10,
                    start_ts: Some(1_700_000_000),
                },
            ]
        );
        // Second call is a no-op.
        assert!(!pin_hl_to_store(&mut store, &mut ctx));
        assert_eq!(store.active("XAUUSD").items.len(), 2);
        // Other symbols are untouched.
        assert!(store.active("US500").items.is_empty());
    }

    #[test]
    fn band_x_span_skips_offscreen_and_tiny_plots() {
        let bars = mk_bars(1_000, 300, 20);
        assert!(band_x_span(&bars, 1_000, 2_200, 0.0, 10.0).is_none());
        assert!(band_x_span(&bars, 50_000, 60_000, 0.0, 400.0).is_none());
        assert!(band_x_span(&[], 1_000, 2_200, 0.0, 400.0).is_none());
        let (left, right, ray_x) = band_x_span(&bars, 1_600, 2_800, 10.0, 400.0).unwrap();
        assert!(left >= 10.0 && right > left && right <= 410.0);
        assert!((ray_x - left).abs() < 1e-3);
    }

    #[test]
    fn matches_chart_checks_symbol_and_lower_tf() {
        let bar = mk_bars(1_000, 300, 1)[0];
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::H4, bar, 100, 0).unwrap();
        assert!(ctx.matches_chart("XAUUSD", Timeframe::M5));
        assert!(ctx.matches_chart("XAUUSD", Timeframe::M15));
        assert!(ctx.matches_chart("XAUUSD", Timeframe::H1));
        assert!(!ctx.matches_chart("XAUUSD", Timeframe::H4));
        assert!(!ctx.matches_chart("XAUUSD", Timeframe::D1));
        assert!(!ctx.matches_chart("US500", Timeframe::M5));
    }
}
