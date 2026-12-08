use crate::icon;
use dioxus::prelude::*;
use dioxus_native::winit::icon::RgbaIcon;
use dioxus_native::winit::window::Window;
use dioxus_native::{Config, LogicalSize, WindowAttributes};
use mail_core::APP_NAME;
use std::sync::Arc;

pub fn launch(app: fn() -> Element, _selftest: bool, _hidden: bool) {
    let window = WindowAttributes::default()
        .with_title(APP_NAME)
        .with_surface_size(LogicalSize::new(1280.0, 820.0))
        .with_window_icon(RgbaIcon::new(icon::rgba(64), 64, 64).ok().map(Into::into));
    let config = Config::new().with_window_attributes(window);
    // 不启用 Dioxus Native 的通用网络加载。应用仍需要 Tokio 来跑定时器。
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_time()
        .build()
        .expect("initialize desktop runtime");
    let _guard = runtime.enter();
    dioxus_native::launch_cfg(app, vec![], vec![Box::new(config)]);
}

pub fn watch_message_links() {}

pub fn show_window() {
    let window = consume_context::<Arc<dyn Window>>();
    window.set_visible(true);
    window.set_minimized(false);
    window.focus_window();
}

pub fn window_visible() -> bool {
    consume_context::<Arc<dyn Window>>()
        .is_visible()
        .unwrap_or(true)
}

pub fn window_focused() -> bool {
    consume_context::<Arc<dyn Window>>().has_focus()
}

pub fn redraw() {
    let window = consume_context::<Arc<dyn Window>>();
    // Native alpha 有时在事件处理后、提交 DOM 变更前合并了重绘请求。
    spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(16)).await;
        window.request_redraw();
    });
}

pub fn quit() {
    std::process::exit(0);
}
