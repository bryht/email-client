//! “设置 › 快捷键”：列出现有的键盘快捷键（只读）。
//!
//! 增改 WebView 或 Native 快捷键时同步更新这里的清单。

use crate::lang::tr;
use dioxus::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(feature = "webview", allow(dead_code))]
pub enum MailAction {
    Search,
    Previous,
    Next,
    Compose,
    Reply,
    Forward,
    Mailbox(usize),
}

#[component]
pub fn MailBindings(
    root: Signal<Option<std::rc::Rc<MountedData>>>,
    on_action: EventHandler<MailAction>,
) -> Element {
    #[cfg(all(feature = "native", not(feature = "webview")))]
    crate::platform::use_mail_keys(root, on_action);
    #[cfg(feature = "webview")]
    let _ = (root, on_action);
    VNode::empty()
}

pub fn adjacent(selected: Option<usize>, count: usize, next: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let target = selected.map_or(0, |at| {
        if next {
            (at + 1).min(count - 1)
        } else {
            at.saturating_sub(1)
        }
    });
    (selected != Some(target)).then_some(target)
}

pub fn native_send(event: &KeyboardEvent) -> bool {
    !crate::platform::WEBVIEW
        && !event.is_composing()
        && !event.is_auto_repeating()
        && event.key() == Key::Named(NamedKey::Enter)
        && event
            .modifiers()
            .intersects(Modifiers::CONTROL | Modifiers::META)
}

/// 修饰键的写法：macOS 上是 ⌘，其他系统是 Ctrl。
const MOD: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};

struct Shortcut {
    /// 依次按住的键；每个元素显示为一个按键。
    keys: &'static [&'static str],
    zh: &'static str,
    en: &'static str,
}

struct Group {
    zh: &'static str,
    en: &'static str,
    note: Option<(&'static str, &'static str)>,
    items: &'static [Shortcut],
}

const GROUPS: &[Group] = &[
    Group {
        zh: "邮件列表与阅读",
        en: "Mail list and reading",
        note: Some((
            "光标在输入框或写信框中、或有对话框打开时，这些单键快捷键不生效。",
            "These single-key shortcuts don't work while typing in a field or the editor, or while a dialog is open.",
        )),
        items: &[
            Shortcut {
                keys: &["/"],
                zh: "搜索",
                en: "Search",
            },
            Shortcut {
                keys: &["J"],
                zh: "下一个对话或搜索结果",
                en: "Next conversation or search result",
            },
            Shortcut {
                keys: &["K"],
                zh: "上一个对话或搜索结果",
                en: "Previous conversation or search result",
            },
            Shortcut {
                keys: &["C"],
                zh: "写新邮件",
                en: "Compose a new message",
            },
            Shortcut {
                keys: &["R"],
                zh: "回复当前邮件",
                en: "Reply to the current message",
            },
            Shortcut {
                keys: &["F"],
                zh: "转发当前邮件",
                en: "Forward the current message",
            },
            Shortcut {
                keys: &["Enter"],
                zh: "打开列表中选中的一行（也可用空格键）",
                en: "Open the focused row in a list (Space works too)",
            },
        ],
    },
    Group {
        zh: "邮箱",
        en: "Mailboxes",
        note: None,
        items: &[
            Shortcut {
                keys: &[MOD, "0"],
                zh: "显示全部邮箱",
                en: "Show all mailboxes",
            },
            Shortcut {
                keys: &[MOD, "1 – 9"],
                zh: "只看第 1 至 9 个邮箱",
                en: "Show only mailbox 1 to 9",
            },
        ],
    },
    Group {
        zh: "写信",
        en: "Writing",
        note: None,
        items: &[
            Shortcut {
                keys: &[MOD, "Enter"],
                zh: "发送正在写的邮件",
                en: "Send the message you're writing",
            },
            Shortcut {
                keys: &[MOD, "B"],
                zh: "粗体",
                en: "Bold",
            },
            Shortcut {
                keys: &[MOD, "I"],
                zh: "斜体",
                en: "Italic",
            },
            Shortcut {
                keys: &[MOD, "U"],
                zh: "下划线",
                en: "Underline",
            },
            Shortcut {
                keys: &["Enter"],
                zh: "在链接地址栏中：添加链接",
                en: "In the link field: add the link",
            },
        ],
    },
    Group {
        zh: "通用",
        en: "General",
        note: None,
        items: &[Shortcut {
            keys: &["Esc"],
            zh: "关闭设置、菜单或链接地址栏；在搜索框中清空搜索",
            en: "Close settings, a menu or the link field; clear the search box",
        }],
    },
];

#[component]
pub fn ShortcutsPanel() -> Element {
    rsx! {
        p { class: "ai-note settings-intro",
            {tr(
                "快捷键目前不能自定义。",
                "Shortcuts can't be customized yet.",
            )}
        }
        for group in GROUPS {
            fieldset { key: "{group.en}", class: "shortcut-group",
                legend { {tr(group.zh, group.en)} }
                if let Some((zh, en)) = group.note {
                    p { class: "ai-note", {tr(zh, en)} }
                }
                dl { class: "shortcut-list",
                    for item in group.items {
                        div { key: "{item.en}", class: "shortcut-row",
                            dt { {tr(item.zh, item.en)} }
                            dd {
                                for (i, key) in item.keys.iter().enumerate() {
                                    span { key: "{i}", class: "shortcut-key",
                                        if i > 0 { span { class: "shortcut-plus", aria_hidden: "true", "+" } }
                                        kbd { "{key}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 清单里的单键快捷键都要在 `SHORTCUTS_JS` 中处理。
    #[test]
    fn listed_single_keys_are_handled() {
        let js = crate::SHORTCUTS_JS;
        for key in ["'/'", "'j'", "'k'", "'c'", "'r'", "'f'", "'Enter'"] {
            assert!(js.contains(key), "SHORTCUTS_JS does not handle {key}");
        }
        assert!(GROUPS.iter().all(|g| !g.items.is_empty()));
    }
}
