use crate::icon;
use dioxus::prelude::*;
use dioxus_native::winit::event::{ElementState, WindowEvent};
use dioxus_native::winit::icon::RgbaIcon;
use dioxus_native::winit::keyboard::{Key, ModifiersState};
use dioxus_native::winit::window::Window;
use dioxus_native::{Config, LogicalSize, NodeHandle, WindowAttributes};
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
        .enable_all()
        .build()
        .expect("initialize desktop runtime");
    let _guard = runtime.enter();
    dioxus_native::launch_cfg(app, vec![], vec![Box::new(config)]);
}

pub fn watch_message_links() {}

/// 刚挂载的滚动区域：在排版前写入滚动位置。之后的排版会按内容把它限制在可滚动范围内，
/// 所以第一帧就画在原处。`scroll` 会立即按（还没有内容的）旧排版限制到 0。
pub fn restore_scroll_top(node: &MountedData, top: f64) -> bool {
    let Some(node) = node.downcast::<NodeHandle>() else {
        return false;
    };
    node.node_mut().scroll_offset_mut().y = top;
    true
}

pub fn focus_mail_row(root: &MountedData) -> bool {
    use blitz_dom::{ScrollBehavior, ScrollLogicalPosition};
    let Some(node) = root.downcast::<NodeHandle>() else {
        return false;
    };
    let mut doc = node.doc_mut();
    let Ok(Some(row)) = doc.query_selector(".conv-row.selected, .search-row.selected") else {
        return false;
    };
    doc.set_focus_to(row);
    doc.scroll_into_view(
        row,
        ScrollBehavior::Instant,
        ScrollLogicalPosition::Nearest,
        ScrollLogicalPosition::Nearest,
    );
    true
}

pub fn use_mail_keys(
    root: Signal<Option<std::rc::Rc<MountedData>>>,
    on_action: EventHandler<crate::shortcuts::MailAction>,
) {
    use blitz_dom::LocalName;
    let mut modifiers = ModifiersState::empty();
    dioxus_native::use_window_event(move |event, _| {
        let event = match event {
            WindowEvent::ModifiersChanged(current) => {
                modifiers = current.state();
                return;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                event
            }
            _ => return,
        };
        let Key::Character(key) = &event.logical_key else {
            return;
        };
        let command = modifiers.control_key() || modifiers.meta_key();
        let Some(action) = crate::shortcuts::mail_action(
            key.as_str(),
            command,
            modifiers.shift_key(),
            modifiers.alt_key(),
        ) else {
            return;
        };
        let root = root.peek();
        let Some(doc) = root
            .as_ref()
            .and_then(|mount| mount.downcast::<NodeHandle>())
            .and_then(NodeHandle::try_doc)
        else {
            return;
        };
        if doc
            .query_selector("[aria-modal='true'], dialog[open]")
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        if !command {
            let mut focused = doc.get_focussed_node_id();
            while let Some(node) = focused.and_then(|id| doc.get_node(id)) {
                if let Some(element) = node.element_data()
                    && (matches!(
                        element.name.local.as_ref(),
                        "input" | "textarea" | "select" | "dialog"
                    ) || matches!(
                        node.attr(LocalName::from("role")),
                        Some("textbox" | "dialog")
                    ) || node.attr(LocalName::from("contenteditable")) == Some("true"))
                {
                    return;
                }
                focused = node.parent;
            }
        }
        drop(doc);
        drop(root);
        on_action.call(action);
    });
}

pub fn show_window() {
    let window = consume_context::<Arc<dyn Window>>();
    window.set_visible(true);
    #[cfg(windows)]
    crate::tray::restore_visibility(window.as_ref());
    window.set_minimized(false);
    window.focus_window();
    window.request_redraw();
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
