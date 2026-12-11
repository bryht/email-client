use dioxus::prelude::*;

/// Blitz 尚未实现系统的 select 弹出列表，这里用按钮和浮层列表代替。
///
/// 和系统下拉框一样：读屏看到的是名为 `label` 的组合框；收起时方向键、Home、End
/// 直接换选项，Enter、空格或 Alt+↓ 展开；展开后方向键移动高亮，Enter 或空格选中，
/// Esc 收起，Tab 收起并照常移走焦点；点了控件以外的地方也会收起。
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
    // 展开时键盘高亮的选项。
    let mut active = use_signal(|| 0usize);
    let mut trigger = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut close = move || {
        open.set(false);
        if let Some(trigger) = trigger.peek().clone() {
            spawn(async move {
                let _ = trigger.set_focus(true).await;
            });
        }
    };
    let index = options.iter().position(|(value, _)| value == &selected);
    let current = index.map_or_else(|| label.to_owned(), |i| options[i].1.clone());
    let count = options.len();
    let values: Vec<String> = options.iter().map(|(value, _)| value.clone()).collect();
    let expanded = open() && !disabled;
    let keydown = move |e: KeyboardEvent| {
        if disabled || count == 0 {
            return;
        }
        let from = if open() { active() } else { index.unwrap_or(0) };
        let key = e.key();
        if key == Key::Named(NamedKey::Enter) || key == Key::Character(" ".into()) {
            e.prevent_default();
            e.stop_propagation();
            if open() {
                close();
                if Some(from) != index {
                    on_select.call(values[from].clone());
                }
            } else {
                active.set(from);
                open.set(true);
            }
            return;
        }
        let target = match key {
            Key::Named(NamedKey::ArrowDown) if e.modifiers().alt() => {
                open.set(true);
                active.set(from);
                None
            }
            Key::Named(NamedKey::ArrowDown) => Some((from + 1).min(count - 1)),
            Key::Named(NamedKey::ArrowUp) => Some(from.saturating_sub(1)),
            Key::Named(NamedKey::Home) | Key::Named(NamedKey::PageUp) => Some(0),
            Key::Named(NamedKey::End) | Key::Named(NamedKey::PageDown) => Some(count - 1),
            Key::Named(NamedKey::Escape) if open() => {
                close();
                None
            }
            Key::Named(NamedKey::Tab) => {
                open.set(false);
                return;
            }
            _ => return,
        };
        e.prevent_default();
        e.stop_propagation();
        if let Some(target) = target {
            if open() {
                active.set(target);
            } else if Some(target) != index {
                on_select.call(values[target].clone());
            }
        }
    };
    // 焦点移出控件（点了别处）时收起列表。焦点在控件内移动时先失焦再聚焦，等到事件处理完再判断。
    let mut inside = use_signal(|| false);
    rsx! {
        div { class: "native-select",
            onfocusin: move |_| inside.set(true),
            onfocusout: move |_| {
                inside.set(false);
                spawn(async move {
                    if !*inside.peek() {
                        open.set(false);
                    }
                });
            },
            button { id, r#type: "button", class: "native-select-current", disabled,
                role: "combobox", aria_label: label, aria_haspopup: "listbox",
                aria_expanded: "{expanded}",
                onmounted: move |e| trigger.set(Some(e.data())),
                onclick: move |_| {
                    active.set(index.unwrap_or(0));
                    open.toggle();
                },
                onkeydown: keydown,
                span { class: "native-select-value", "{current}" }
                span { class: "native-select-arrow", aria_hidden: "true", "⌄" }
            }
            // 保留节点，让 Blitz 在菜单收起时仍能访问上一帧的布局子节点。
            div { class: "native-select-options", role: "listbox", aria_label: label, hidden: !expanded,
                // 点选项时焦点留在按钮上，列表不因失焦先收起。
                onmousedown: move |e| e.prevent_default(),
                for (i, (value, title)) in options.into_iter().enumerate() {
                    div { key: "{value}", role: "option", class: "native-select-option",
                        class: if i == active() { "active" },
                        aria_selected: "{Some(i) == index}",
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
