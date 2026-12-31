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
    ToggleDemarkers,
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
    pub show_demarkers: bool,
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
            show_demarkers: true,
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

/// Number of whole `source_tf` trading periods rays persist after the period
/// in which price first breaks outside the drilled candle's High/Low bounds.
pub const POST_BREAKOUT_PERIODS: usize = 3;

/// Compute the optional UTC timestamp where projected drill High/Low rays
/// terminate after a breakout.
///
/// Scans `bars` (chronological) strictly after `drill.source_close_ts`:
/// - Finds the first breakout bar where `bar.high > drill.high || bar.low < drill.low`.
/// - If no breakout occurs in the loaded bars, returns `None` (rays extend right unbounded).
/// - If a breakout occurs in `source_tf` period `P_break`, counts distinct
///   subsequent `source_tf` buckets strictly after `P_break` present in `bars`
///   (using `htf_bucket_start` so weekends/holidays are skipped naturally).
/// - Returns `Some(bar.timestamp)` for the first bar of the 4th subsequent
///   period (right after 3 whole post-breakout periods), or `None` if fewer
///   than 4 subsequent periods exist in the loaded data.
pub fn drill_ray_end_ts(bars: &[Bar], drill: &DrillContext) -> Option<i64> {
    let mut break_bucket: Option<i64> = None;
    let mut last_counted_bucket: Option<i64> = None;
    let mut subsequent_periods = 0usize;

    for bar in bars {
        if bar.timestamp <= drill.source_close_ts {
            continue;
        }
        if !bar.high.is_finite() || !bar.low.is_finite() {
            continue;
        }
        let bucket = htf_bucket_start(bar.timestamp, drill.source_tf);
        match break_bucket {
            None => {
                if bar.high > drill.high || bar.low < drill.low {
                    break_bucket = Some(bucket);
                    last_counted_bucket = Some(bucket);
                }
            }
            Some(pb) => {
                if bucket > pb && Some(bucket) != last_counted_bucket {
                    last_counted_bucket = Some(bucket);
                    subsequent_periods += 1;
                    if subsequent_periods > POST_BREAKOUT_PERIODS {
                        return Some(bar.timestamp);
                    }
                }
            }
        }
    }
    None
}

/// Compute the horizontal pixel span `(ray_start_x, ray_end_x)` for the
/// active drill candle's projected High/Low rays against the currently
/// visible bars and optional `ray_end_ts` horizon.
///
/// Unlike `band_x_span`, rays remain visible even when the shaded source
/// candle `[source_open_ts, source_close_ts)` has scrolled off-screen left:
/// `ray_start_x` is clamped to `plot_left`. Returns `None` when the plot is
/// too small, `visible_bars` is empty, the source candle starts after the
/// visible window, or `ray_end_ts` is at or before the first visible bar.
pub fn drill_ray_x_span(
    visible_bars: &[Bar],
    open_ts: i64,
    ray_end_ts: Option<i64>,
    plot_left: f32,
    plot_width: f32,
) -> Option<(f32, f32)> {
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

    // Source candle hasn't started yet in this viewport.
    if open_ts >= last_close_ts {
        return None;
    }

    // Horizon ended before (or at the start of) the first visible bar.
    if let Some(end_ts) = ray_end_ts {
        if end_ts <= first_ts {
            return None;
        }
    }

    let plot_right = plot_left + plot_width;
    let n = visible_bars.len();
    let slot_w = plot_width / n as f32;

    let ray_start_x = if open_ts < first_ts {
        plot_left
    } else {
        let start_idx = visible_bars.partition_point(|b| b.timestamp < open_ts);
        (plot_left + start_idx.min(n - 1) as f32 * slot_w).clamp(plot_left, plot_right)
    };

    let ray_end_x = match ray_end_ts {
        None => plot_right,
        Some(end_ts) => {
            if end_ts >= last_close_ts {
                plot_right
            } else {
                let end_idx = visible_bars.partition_point(|b| b.timestamp < end_ts);
                (plot_left + end_idx.min(n) as f32 * slot_w).clamp(plot_left, plot_right)
            }
        }
    };

    if ray_end_x <= ray_start_x {
        return None;
    }

    Some((ray_start_x, ray_end_x))
}

/// A single vertical boundary demarker for a surrounding `source_tf` candle.
/// Intentionally carries no horizontal High/Low prices: horizontal rays stay
/// strictly on the selected drill candle.
#[derive(Debug, Clone, PartialEq)]
pub struct HtfBoundaryDemarker {
    /// Visible bar index where the new `source_tf` period begins.
    pub bar_idx: usize,
    /// Aligned `source_tf` bucket start timestamp (UTC seconds).
    pub bucket_ts: i64,
    /// Actual timestamp of the first visible bar in this period.
    pub bar_ts: i64,
    /// Pixel x-coordinate of the vertical boundary line inside the plot.
    pub x: f32,
}

/// Align a UTC timestamp down to its `source_tf` candle bucket start, matching
/// `bajang_data::fortress::resample_bars`.
pub fn htf_bucket_start(ts: i64, source_tf: Timeframe) -> i64 {
    let secs = timeframe_secs(source_tf).max(1);
    ts.div_euclid(secs) * secs
}

/// Compact muted header label for a surrounding `source_tf` boundary demarker.
/// Uses `Nov 19` style for `1D` and `08:00` style for intraday timeframes.
pub fn format_demarker_label(ts: i64, source_tf: Timeframe) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (_year, month, day) = crate::chart::civil_from_days(days);
    let hour = secs / 3600;
    let min = (secs % 3600) / 60;
    match source_tf {
        Timeframe::D1 => {
            let mon = MONTHS
                .get(month.saturating_sub(1) as usize)
                .copied()
                .unwrap_or("???");
            format!("{mon} {day}")
        }
        Timeframe::H4 | Timeframe::H1 | Timeframe::M15 | Timeframe::M5 => {
            format!("{hour:02}:{min:02}")
        }
    }
}

/// Compute visible vertical boundary demarkers for surrounding `source_tf`
/// candles before and after the selected drill window `[source_open_ts, source_close_ts)`.
///
/// Period transitions are detected on actual loaded bar timestamps using
/// `source_tf` bucket alignment so weekend/holiday gaps land cleanly on the
/// first bar of the new period without panicking or producing duplicate lines.
/// The selected candle's own left/right edges are skipped so they keep their
/// accented highlight border.
pub fn htf_boundary_demarkers(
    visible_bars: &[Bar],
    source_tf: Timeframe,
    source_open_ts: i64,
    source_close_ts: i64,
    plot_left: f32,
    plot_width: f32,
) -> Vec<HtfBoundaryDemarker> {
    if visible_bars.is_empty()
        || !plot_left.is_finite()
        || !plot_width.is_finite()
        || plot_width < 20.0
    {
        return Vec::new();
    }
    let n = visible_bars.len();
    let slot_w = plot_width / n as f32;
    let plot_right = plot_left + plot_width;
    let selected_open_bucket = htf_bucket_start(source_open_ts, source_tf);
    let selected_close_bucket = htf_bucket_start(source_close_ts, source_tf);
    let selected_band = band_x_span(
        visible_bars,
        source_open_ts,
        source_close_ts,
        plot_left,
        plot_width,
    );

    let mut out = Vec::new();
    let mut prev_bucket: Option<i64> = None;

    for (idx, bar) in visible_bars.iter().enumerate() {
        let bucket = htf_bucket_start(bar.timestamp, source_tf);
        let is_transition = match prev_bucket {
            None => false,
            Some(prev) => bucket != prev,
        };
        prev_bucket = Some(bucket);
        if !is_transition {
            continue;
        }
        // Skip the selected candle's own left/right bucket edges.
        if bucket == selected_open_bucket || bucket == selected_close_bucket {
            continue;
        }
        let x = (plot_left + idx as f32 * slot_w).clamp(plot_left, plot_right);
        // Skip if a weekend/holiday gap pushed the next bar's bucket past
        // selected_close_bucket while still aligning with the highlighted band edge.
        if let Some((band_left, band_right, _)) = selected_band {
            if (x - band_left).abs() < 0.5 || (x - band_right).abs() < 0.5 {
                continue;
            }
        }
        if x <= plot_left + 0.5 || x >= plot_right - 0.5 {
            continue;
        }
        out.push(HtfBoundaryDemarker {
            bar_idx: idx,
            bucket_ts: bucket,
            bar_ts: bar.timestamp,
            x,
        });
    }
    out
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
        assert!(ctx.show_demarkers);
        assert!(ctx.matches_chart("XAUUSD", Timeframe::M5));
        assert!(ctx.matches_chart("XAUUSD", Timeframe::M15));
        assert!(ctx.matches_chart("XAUUSD", Timeframe::H1));
        assert!(!ctx.matches_chart("XAUUSD", Timeframe::H4));
        assert!(!ctx.matches_chart("XAUUSD", Timeframe::D1));
        assert!(!ctx.matches_chart("US500", Timeframe::M5));
    }

    #[test]
    fn boundary_demarkers_detect_before_and_after_across_lower_tfs() {
        // UTC midnight-aligned start: 2024-11-18T00:00:00Z
        let midnight = 1_731_888_000_i64;
        // 4H drill candle at 08:00..12:00 UTC surrounded by 00:00, 04:00, 12:00, 16:00, 20:00.
        let selected_open = midnight + 8 * 3600;
        let selected_close = midnight + 12 * 3600;

        for (ltf, step) in [
            (Timeframe::M5, 300),
            (Timeframe::M15, 900),
            (Timeframe::H1, 3_600),
        ] {
            let count = (24 * 3600 / step) as usize;
            let bars = mk_bars(midnight, step, count);
            let demarkers = htf_boundary_demarkers(
                &bars,
                Timeframe::H4,
                selected_open,
                selected_close,
                0.0,
                1000.0,
            );
            // Expect transitions at 04:00 (before), 16:00 and 20:00 (after).
            // 00:00 is left edge; 08:00 and 12:00 are the selected candle's own edges.
            let expected_buckets = vec![
                midnight + 4 * 3600,
                midnight + 16 * 3600,
                midnight + 20 * 3600,
            ];
            let actual_buckets: Vec<i64> = demarkers.iter().map(|d| d.bucket_ts).collect();
            assert_eq!(actual_buckets, expected_buckets, "failed for {ltf:?}");
            // Verify x positions are strictly increasing and inside the plot.
            for w in demarkers.windows(2) {
                assert!(w[0].x < w[1].x);
            }
            for d in &demarkers {
                assert!(d.x > 0.0 && d.x < 1000.0);
            }
        }
    }

    #[test]
    fn boundary_demarkers_skip_selected_edges_and_handle_gaps() {
        // Friday 2024-11-15T00:00:00Z = 1_731_628_800
        let thu = 1_731_542_400_i64; // 2024-11-14
        let fri = thu + 86_400; // 2024-11-15 (selected D1 candle)
        let mon = thu + 4 * 86_400; // 2024-11-18 (weekend gap)
        let tue = thu + 5 * 86_400; // 2024-11-19
        let wed = thu + 6 * 86_400; // 2024-11-20

        let mut bars = Vec::new();
        // Sparse H1 bars: Thu (from 12:00), Fri (full), weekend gap, Mon (opens late at 03:00), Tue, Wed.
        bars.extend(mk_bars(thu + 12 * 3600, 3_600, 12));
        bars.extend(mk_bars(fri, 3_600, 24));
        bars.extend(mk_bars(mon + 3 * 3600, 3_600, 21));
        bars.extend(mk_bars(tue, 3_600, 24));
        bars.extend(mk_bars(wed, 3_600, 12));

        let demarkers =
            htf_boundary_demarkers(&bars, Timeframe::D1, fri, fri + 86_400, 20.0, 900.0);
        // Selected Fri's left edge (fri) and right edge (mon opening after gap)
        // must both be skipped so only Tue and Wed remain.
        let buckets: Vec<i64> = demarkers.iter().map(|d| d.bucket_ts).collect();
        assert_eq!(buckets, vec![tue, wed]);
        assert_eq!(format_demarker_label(tue, Timeframe::D1), "Nov 19");
        assert_eq!(format_demarker_label(wed, Timeframe::D1), "Nov 20");
        assert_eq!(format_demarker_label(thu + 8 * 3600, Timeframe::H4), "08:00");
        assert_eq!(format_demarker_label(thu + 16 * 3600, Timeframe::H4), "16:00");

        // Tiny plot / empty bars produce no demarkers and never panic.
        assert!(htf_boundary_demarkers(&bars, Timeframe::D1, fri, fri + 86_400, 0.0, 10.0).is_empty());
        assert!(htf_boundary_demarkers(&[], Timeframe::D1, fri, fri + 86_400, 0.0, 500.0).is_empty());
    }

    #[test]
    fn boundary_demarkers_only_produce_vertical_positions() {
        // Structural guarantee: HtfBoundaryDemarker carries only vertical
        // bar/timestamp/x coordinates and no horizontal price levels.
        let midnight = 1_731_888_000_i64;
        let bars = mk_bars(midnight, 3_600, 24);
        let demarkers = htf_boundary_demarkers(
            &bars,
            Timeframe::H4,
            midnight + 4 * 3600,
            midnight + 8 * 3600,
            0.0,
            800.0,
        );
        assert!(!demarkers.is_empty());
        // None of the demarkers duplicate the selected candle's open/close buckets.
        for d in &demarkers {
            assert_ne!(d.bucket_ts, midnight + 4 * 3600);
            assert_ne!(d.bucket_ts, midnight + 8 * 3600);
            assert!(d.bar_idx < bars.len());
            assert_eq!(bars[d.bar_idx].timestamp, d.bar_ts);
        }
    }

    fn mk_flat_day(day_start: i64, step: i64, low: f64, high: f64) -> Vec<Bar> {
        let count = (86_400 / step) as usize;
        let mid = (low + high) * 0.5;
        (0..count)
            .map(|i| Bar {
                timestamp: day_start + i as i64 * step,
                open: mid,
                high,
                low,
                close: mid,
                volume: 10.0,
            })
            .collect()
    }

    #[test]
    fn rays_remain_visible_when_source_candle_scrolled_offscreen_left() {
        let d0 = 1_726_617_600_i64; // 2024-09-18 (source D1 candle)
        let d1 = d0 + 86_400; // 2024-09-19
        let d2 = d0 + 2 * 86_400; // 2024-09-20
        let source_bar = Bar {
            timestamp: d0,
            open: 4350.0,
            high: 4399.36,
            low: 4334.10,
            close: 4360.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::D1, source_bar, 120, 0).unwrap();

        // Viewport only shows Sep 19 & Sep 20; Sep 18 is completely off-screen left.
        let mut visible = Vec::new();
        visible.extend(mk_flat_day(d1, 3_600, 4340.0, 4390.0));
        visible.extend(mk_flat_day(d2, 3_600, 4345.0, 4388.0));

        // Shaded band returns None (no off-screen box)...
        assert!(band_x_span(&visible, ctx.source_open_ts, ctx.source_close_ts, 40.0, 800.0).is_none());
        // ...but projected rays stay clamped to plot_left and run to plot_right.
        let (rx0, rx1) =
            drill_ray_x_span(&visible, ctx.source_open_ts, None, 40.0, 800.0).unwrap();
        assert!((rx0 - 40.0).abs() < 1e-3);
        assert!((rx1 - 840.0).abs() < 1e-3);
    }

    #[test]
    fn no_breakout_extends_rays_unbounded() {
        let d0 = 1_726_617_600_i64; // Wed
        let source_bar = Bar {
            timestamp: d0,
            open: 4350.0,
            high: 4400.0,
            low: 4330.0,
            close: 4360.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::D1, source_bar, 120, 0).unwrap();

        let mut bars = Vec::new();
        for offset in 0..6 {
            // Every subsequent day stays strictly inside [4330, 4400] (even exact touches do not break).
            bars.extend(mk_flat_day(d0 + offset * 86_400, 3_600, 4330.0, 4400.0));
        }

        assert_eq!(drill_ray_end_ts(&bars, &ctx), None);
        let visible = &bars[48..];
        let (rx0, rx1) =
            drill_ray_x_span(visible, ctx.source_open_ts, None, 20.0, 600.0).unwrap();
        assert!((rx0 - 20.0).abs() < 1e-3);
        assert!((rx1 - 620.0).abs() < 1e-3);
    }

    #[test]
    fn breakout_persists_three_full_trading_periods_skipping_weekend() {
        // 2024-09-18 (Wed) selected D1 bar.
        let wed = 1_726_617_600_i64;
        let thu = wed + 86_400; // P_break (breakout occurs here)
        let fri = wed + 2 * 86_400; // Subsequent trading period 1
        // Sat/Sun gap skipped automatically
        let mon = wed + 5 * 86_400; // Subsequent trading period 2
        let tue = wed + 6 * 86_400; // Subsequent trading period 3 (rays end after this)
        let wed_next = wed + 7 * 86_400; // Period 4 (ray terminates at start of this period)

        let source_bar = Bar {
            timestamp: wed,
            open: 4350.0,
            high: 4400.0,
            low: 4330.0,
            close: 4360.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::D1, source_bar, 120, 0).unwrap();

        let mut bars = Vec::new();
        bars.extend(mk_flat_day(wed, 3_600, 4330.0, 4400.0));
        // Thursday breaks below 4330 on bar 10
        let mut thu_bars = mk_flat_day(thu, 3_600, 4340.0, 4390.0);
        thu_bars[10].low = 4325.0;
        bars.extend(thu_bars);
        bars.extend(mk_flat_day(fri, 3_600, 4320.0, 4380.0));
        // Weekend gap (no Sat/Sun bars)
        bars.extend(mk_flat_day(mon, 3_600, 4315.0, 4370.0));
        bars.extend(mk_flat_day(tue, 3_600, 4310.0, 4365.0));
        bars.extend(mk_flat_day(wed_next, 3_600, 4305.0, 4360.0));

        let end_ts = drill_ray_end_ts(&bars, &ctx);
        assert_eq!(end_ts, Some(wed_next));

        // When viewport spans Mon..Wed_next (source off-screen left, horizon inside viewport),
        // ray starts at plot_left and terminates exactly on the Wed_next boundary.
        let mon_idx = bars.iter().position(|b| b.timestamp == mon).unwrap();
        let visible = &bars[mon_idx..]; // 72 bars: 24 Mon, 24 Tue, 24 Wed_next
        let (rx0, rx1) =
            drill_ray_x_span(visible, ctx.source_open_ts, end_ts, 50.0, 720.0).unwrap();
        assert!((rx0 - 50.0).abs() < 1e-3);
        // 48 of 72 bars belong to Mon+Tue, so end_x = 50 + 48/72 * 720 = 530.0
        assert!((rx1 - 530.0).abs() < 1e-3);

        // When viewport has scrolled completely to Wed_next, rays stop rendering cleanly.
        let wed_next_idx = bars.iter().position(|b| b.timestamp == wed_next).unwrap();
        let after_visible = &bars[wed_next_idx..];
        assert!(drill_ray_x_span(after_visible, ctx.source_open_ts, end_ts, 50.0, 720.0).is_none());
    }

    #[test]
    fn fewer_than_three_periods_after_breakout_extends_to_end() {
        let wed = 1_726_617_600_i64;
        let thu = wed + 86_400; // P_break
        let fri = wed + 2 * 86_400; // Subsequent period 1
        let mon = wed + 5 * 86_400; // Subsequent period 2

        let source_bar = Bar {
            timestamp: wed,
            open: 4350.0,
            high: 4400.0,
            low: 4330.0,
            close: 4360.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::D1, source_bar, 120, 0).unwrap();

        let mut bars = Vec::new();
        bars.extend(mk_flat_day(wed, 3_600, 4330.0, 4400.0));
        let mut thu_bars = mk_flat_day(thu, 3_600, 4340.0, 4410.0); // breaks above 4400
        thu_bars[0].high = 4405.0;
        bars.extend(thu_bars);
        bars.extend(mk_flat_day(fri, 3_600, 4350.0, 4415.0));
        bars.extend(mk_flat_day(mon, 3_600, 4360.0, 4420.0));

        assert_eq!(drill_ray_end_ts(&bars, &ctx), None);
    }

    #[test]
    fn drill_ray_end_ts_ignores_breakout_exactly_at_source_close_ts() {
        let wed = 1_726_617_600_i64;
        let thu = wed + 86_400; // == ctx.source_close_ts
        let source_bar = Bar {
            timestamp: wed,
            open: 4350.0,
            high: 4400.0,
            low: 4330.0,
            close: 4360.0,
            volume: 100.0,
        };
        let ctx = DrillContext::from_bar("XAUUSD", Timeframe::D1, source_bar, 120, 0).unwrap();

        let mut bars = Vec::new();
        bars.extend(mk_flat_day(wed, 3_600, 4330.0, 4400.0));
        // Only the bar exactly at source_close_ts breaks outside [4330, 4400]; all later bars stay inside.
        for offset in 1..6 {
            bars.extend(mk_flat_day(wed + offset * 86_400, 3_600, 4335.0, 4395.0));
        }
        let close_idx = bars.iter().position(|b| b.timestamp == thu).unwrap();
        bars[close_idx].high = 4450.0;
        bars[close_idx].low = 4280.0;

        assert_eq!(drill_ray_end_ts(&bars, &ctx), None);
    }

    #[test]
    fn drill_ray_x_span_guards_future_and_tiny_plots() {
        let d0 = 1_726_617_600_i64;
        let bars = mk_flat_day(d0, 3_600, 100.0, 110.0);
        // Tiny plot width
        assert!(drill_ray_x_span(&bars, d0, None, 0.0, 10.0).is_none());
        // Empty visible bars
        assert!(drill_ray_x_span(&[], d0, None, 0.0, 400.0).is_none());
        // Source candle strictly after visible window
        assert!(drill_ray_x_span(&bars, d0 + 10 * 86_400, None, 0.0, 400.0).is_none());
    }
}
