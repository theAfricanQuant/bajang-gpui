// Longbridge-lite dark palette + small shared render helpers.
use bajang_core::studies::Outcome;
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
pub const ACCENT_DARK: Rgba = c(0x0b0e14);
pub const UP_FG: Rgba = c(0x4ade80);
pub const UP_BG: Rgba = c(0x14351f);
pub const DOWN_FG: Rgba = c(0xf87171);
pub const DOWN_BG: Rgba = c(0x3a1620);
pub const WARN_FG: Rgba = c(0xfbbf24);
pub const WARN_BG: Rgba = c(0x3a2c14);
pub const NEUTRAL_FG: Rgba = c(0x94a3b8);
pub const NEUTRAL_BG: Rgba = c(0x232936);

pub fn outcome_meta(outcome: &Outcome) -> (&'static str, Rgba, Rgba) {
    match outcome {
        Outcome::SingleUp => ("Single Up", UP_FG, UP_BG),
        Outcome::SingleDown => ("Single Down", DOWN_FG, DOWN_BG),
        Outcome::DoubleBreak => ("Double Break", WARN_FG, WARN_BG),
        Outcome::NoBreak => ("No Break", NEUTRAL_FG, NEUTRAL_BG),
        Outcome::Excluded => ("Excluded", MUTED, ROW_ALT),
    }
}

pub fn kpi_card(label: &str, value: String, sub: Option<String>) -> Div {
    let mut card = div()
        .flex_1()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_lg()
        .bg(CARD)
        .border_1()
        .border_color(BORDER)
        .child(div().text_sm().text_color(MUTED).child(label.to_string()))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        );
    if let Some(sub) = sub {
        card = card.child(div().text_sm().text_color(MUTED).child(sub));
    }
    card
}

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
