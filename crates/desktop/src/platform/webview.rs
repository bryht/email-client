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

/// 把邮件界面快捷键的按键交给 Rust，由 `shortcuts::mail_action` 和界面的操作函数处理，与 Native 相同。
///
/// 网页里只留一个全局 `keydown` 监听：焦点落在 `body` 上（例如刚点过的按钮被移除）时，
/// rsx 元素收不到按键。监听只判断按键是否可能是快捷键，以便同步阻止默认行为（Ctrl+0 会还原缩放），
/// 不点击按钮，也不读写界面状态。重新挂载时由最新的接收者替换旧的。
const MAIL_KEYS_JS: &str = r#"
window.__ldMailKeys = msg => dioxus.send(msg);
if (!window.__ldMailKeyListener) {
  window.__ldMailKeyListener = true;
  document.addEventListener('keydown', e => {
    const send = window.__ldMailKeys;
    if (!send || e.isComposing || e.altKey) return;
    if (document.querySelector('dialog[open], [aria-modal="true"]')) return;
    const command = e.ctrlKey || e.metaKey;
    if (command) {
      if (e.shiftKey || !/^[0-9]$/.test(e.key) || !document.querySelector('[data-view]')) return;
    } else {
      if (!['/', 'j', 'k', 'c', 'r', 'f'].includes(e.key)) return;
      if (e.target.closest?.('input, textarea, select, [contenteditable="true"], dialog, [role="dialog"]')) return;
    }
    e.preventDefault();
    send({ key: e.key, command });
  });
}
"#;

#[derive(serde::Deserialize)]
struct MailKey {
    key: String,
    command: bool,
}

pub fn use_mail_keys(
    _root: Signal<Option<std::rc::Rc<MountedData>>>,
    on_action: EventHandler<crate::shortcuts::MailAction>,
) {
    use_future(move || async move {
        let mut keys = document::eval(MAIL_KEYS_JS);
        while let Ok(MailKey { key, command }) = keys.recv().await {
            if let Some(action) = crate::shortcuts::mail_action(&key, command, false, false) {
                on_action.call(action);
            }
        }
    });
}

/// 用 J / K 换了对话或搜索结果后，焦点跟到选中的一行，并让它进入可见范围。
/// WebView 由 `KEEP_SCROLL_JS` 在绘制前恢复滚动位置。
pub fn restore_scroll_top(_node: &MountedData, _top: f64) -> bool {
    false
}

pub fn focus_mail_row(_root: &MountedData) -> bool {
    document::eval(
        "requestAnimationFrame(() => { const row = document.querySelector('.conv-list .conv-row.selected, .conv-list .search-row.selected'); \
         if (row) { row.focus({ preventScroll: true }); row.scrollIntoView({ block: 'nearest' }); } });",
    );
    true
}
