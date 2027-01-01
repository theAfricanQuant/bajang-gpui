// Longbridge-lite dark palette + small shared render helpers.
use gpui::*;

pub const fn c(hex: u32) -> Rgba {
    let [_, r, g, b] = hex.to_be_bytes();
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

// Core shell palette: #0f1117 base, #171b24 panels, #262c3a borders.
pub const BG: Rgba = c(0x0f1117);
pub const CARD: Rgba = c(0x171b24);
pub const BORDER: Rgba = c(0x262c3a);
pub const ROW_ALT: Rgba = c(0x141821);
pub const TEXT: Rgba = c(0xe7eaf2);
pub const MUTED: Rgba = c(0x8b93a7);
pub const ACCENT: Rgba = c(0x6c8cff);
pub const ACCENT_HOVER: Rgba = c(0x829eff);
pub const ACCENT_DARK: Rgba = c(0x0b0e14);
pub const UP_FG: Rgba = c(0x4ade80);
pub const UP_BG: Rgba = c(0x14351f);
pub const DOWN_FG: Rgba = c(0xf87171);
pub const DOWN_BG: Rgba = c(0x3a1620);
/// Bearish IB extension color (>=4.5:1 contrast on dark CARD #171B24).
pub const MAROON: Rgba = c(0xdc5570);
pub const WARN_FG: Rgba = c(0xfbbf24);
pub const WARN_BG: Rgba = c(0x3a2c14);
pub const NEUTRAL_FG: Rgba = c(0x94a3b8);
pub const NEUTRAL_BG: Rgba = c(0x232936);
pub const SCREENED_FG: Rgba = c(0x7dd3fc);
pub const SCREENED_BG: Rgba = c(0x162b38);

pub fn status_banner(bg: Rgba, fg: Rgba, message: String) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded_md()
        .text_sm()
        .bg(bg)
        .text_color(fg)
        .child(message)
}

/// Top-bordered footer row with a crisp right-aligned `OK` button for
/// multi-select and configurable dropdown popovers that stay open while
/// toggling options.
pub fn dropdown_ok_footer(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .w_full()
        .mt_1()
        .pt_1p5()
        .border_t_1()
        .border_color(BORDER)
        .flex()
        .flex_row()
        .justify_end()
        .child(
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(ACCENT)
                .text_color(ACCENT_DARK)
                .hover(|s| s.bg(ACCENT_HOVER))
                .child("OK")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(on_click),
        )
}
