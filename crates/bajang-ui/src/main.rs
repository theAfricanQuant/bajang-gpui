use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use gpui_platform::application;

struct BajangApp;

impl Render for BajangApp {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgb(0x101018))
            .text_xl()
            .child(div().text_color(gpui::white()).child(bajang_core::app_name()))
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(800.0), px(600.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(480.0), px(360.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from(bajang_core::app_name())),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                focus: true,
                show: true,
                app_id: Some("bajang".to_string()),
                ..Default::default()
            },
            |_window, cx| cx.new(|_| BajangApp),
        )
        .detach();
        cx.activate(true);
    });
}