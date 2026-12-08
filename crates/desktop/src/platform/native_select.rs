use dioxus::prelude::*;

/// Blitz 尚未实现系统的 select 弹出列表。用普通按钮保留鼠标和键盘选择。
#[component]
pub fn NativeSelect(
    id: Option<&'static str>,
    label: &'static str,
    options: Vec<(String, String)>,
    selected: String,
    #[props(default)] disabled: bool,
    on_select: EventHandler<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let mut trigger = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut close = move || {
        open.set(false);
        if let Some(trigger) = trigger.peek().clone() {
            spawn(async move {
                let _ = trigger.set_focus(true).await;
            });
        }
    };
    let current = options
        .iter()
        .find(|(value, _)| value == &selected)
        .map_or_else(|| label.to_owned(), |(_, title)| title.clone());
    rsx! {
        div { class: "native-select",
            onkeydown: move |e: KeyboardEvent| {
                if open() && e.key() == Key::Named(NamedKey::Escape) {
                    e.stop_propagation();
                    close();
                }
            },
            button { id, r#type: "button", class: "native-select-current", disabled,
                aria_label: "{label}: {current}", aria_expanded: "{open() && !disabled}",
                onmounted: move |e| trigger.set(Some(e.data())),
                onclick: move |_| open.toggle(),
                "{current}" span { aria_hidden: "true", "⌄" }
            }
            // 保留节点，让 Blitz 在菜单收起时仍能访问上一帧的布局子节点。
            div { class: "native-select-options", role: "group", aria_label: label, hidden: !open() || disabled,
                for (value, title) in options {
                    button { key: "{value}", r#type: "button", aria_pressed: "{value == selected}",
                        onclick: move |_| {
                            close();
                            on_select.call(value.clone());
                        },
                        "{title}"
                    }
                }
            }
        }
    }
}
