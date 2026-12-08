use crate::{icon, links, selftest, tray};
use dioxus::desktop::{self, Config, LogicalSize, WindowBuilder, WindowCloseBehaviour};
use dioxus::prelude::*;
use mail_core::APP_NAME;

#[component]
pub fn MessageBody(
    srcdoc: String,
    title: String,
    #[props(default)] active: bool,
    #[props(default)] on_activate: Option<EventHandler<()>>,
) -> Element {
    let _ = on_activate; // WebView 的 iframe 焦点由时间线捕获。
    rsx! {
        div { class: "frame-wrap",
            iframe {
                id: if active { "ld-email-frame" } else { "" },
                class: "msg-frame",
                title,
                "sandbox": "",
                srcdoc,
            }
        }
    }
}

pub fn launch(app: fn() -> Element, selftest: bool, hidden: bool) {
    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_visible(!(hidden && tray::SUPPORTED))
        .with_window_icon(desktop::tao::window::Icon::from_rgba(icon::rgba(64), 64, 64).ok());
    let mut config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_disable_context_menu(false)
        .with_navigation_handler(links::route);
    if selftest {
        config = config.with_custom_head(selftest::HEAD_PROBE.to_string());
    } else if tray::SUPPORTED {
        config = config.with_close_behaviour(WindowCloseBehaviour::WindowHides);
    }
    dioxus::LaunchBuilder::desktop()
        .with_cfg(config)
        .launch(app);
}

pub fn watch_message_links() {
    #[cfg(windows)]
    use_hook(|| links::watch_frames(&desktop::window().webview));
}

pub fn show_window() {
    let window = desktop::window();
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

pub fn window_visible() -> bool {
    desktop::window().is_visible()
}

pub fn window_focused() -> bool {
    desktop::window().is_focused()
}

pub fn redraw() {}

pub fn quit() {
    let window = desktop::window();
    window.set_close_behavior(WindowCloseBehaviour::WindowCloses);
    window.close();
}
