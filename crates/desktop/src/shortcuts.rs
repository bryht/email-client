//! “设置 › 快捷键”：列出现有的键盘快捷键（只读）。
//!
//! 增改 WebView 或 Native 快捷键时同步更新这里的清单。

use crate::lang::tr;
use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    crate::platform::use_mail_keys(root, on_action);
    VNode::empty()
}

/// 用 J / K 换了对话、搜索结果或文件夹中的邮件后，焦点跟到选中的一行。
#[component]
pub fn RowFocus(
    root: Signal<Option<std::rc::Rc<MountedData>>>,
    mut request: Signal<bool>,
) -> Element {
    use_effect(move || {
        if request()
            && let Some(root) = root.read().as_ref()
            && crate::platform::focus_mail_row(root)
        {
            request.set(false);
        }
    });
    VNode::empty()
}

/// 文件夹列表中与当前选中相邻的一封。`rows` 按列表顺序排列。
pub fn adjacent_filed<'a>(
    rows: impl Iterator<Item = &'a crate::folders::Item>,
    folder: mail_store::SpecialFolder,
    picked: Option<&crate::collection::MessageKey>,
    next: bool,
) -> Option<crate::collection::MessageKey> {
    let rows: Vec<_> = rows.filter(|item| item.folder == folder).collect();
    let selected = picked.and_then(|key| rows.iter().position(|item| &item.key == key));
    adjacent(selected, rows.len(), next).map(|at| rows[at].key.clone())
}

/// 邮件界面的键盘快捷键（两个前端共用）。`command` 为按住 Ctrl 或 ⌘，Alt 组合键不处理。
///
/// 单键快捷键只在焦点不在输入框、写信框或对话框中时由平台层送来。
pub fn mail_action(key: &str, command: bool, shift: bool, alt: bool) -> Option<MailAction> {
    if alt {
        return None;
    }
    if command {
        let [number @ b'0'..=b'9'] = key.as_bytes() else {
            return None;
        };
        return (!shift).then(|| MailAction::Mailbox(usize::from(number - b'0')));
    }
    Some(match key {
        "/" => MailAction::Search,
        "j" => MailAction::Next,
        "k" => MailAction::Previous,
        "c" => MailAction::Compose,
        "r" => MailAction::Reply,
        "f" => MailAction::Forward,
        _ => return None,
    })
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

/// Ctrl/⌘+Enter：由回信面板和新邮件面板的 `onkeydown` 处理，两个前端相同。
pub fn send_shortcut(event: &KeyboardEvent) -> bool {
    !event.is_composing()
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

    /// 清单里的单键快捷键都有对应的操作。
    #[test]
    fn listed_single_keys_are_handled() {
        for key in ["/", "j", "k", "c", "r", "f"] {
            assert!(
                mail_action(key, false, false, false).is_some(),
                "{key} has no action"
            );
            assert!(
                GROUPS[0]
                    .items
                    .iter()
                    .any(|item| item.keys == [key.to_uppercase().as_str()]),
                "{key} is not listed"
            );
        }
        assert!(GROUPS.iter().all(|g| !g.items.is_empty()));
    }

    #[test]
    fn folder_rows_step_within_the_open_folder() {
        use crate::collection::MessageKey;
        use crate::folders::Item;
        use mail_store::SpecialFolder::{Archive, Junk};
        let email = mail_core::Email::parse(b"From: a@example.test\r\nSubject: x\r\n\r\nbody")
            .expect("parse");
        let item = |folder, id: &str| Item {
            folder,
            key: MessageKey {
                source: 0,
                id: id.into(),
            },
            email: email.clone(),
        };
        let rows = [item(Archive, "a1"), item(Junk, "j1"), item(Archive, "a2")];
        let id = |key: Option<MessageKey>| key.map(|k| k.id);
        assert_eq!(
            id(adjacent_filed(rows.iter(), Archive, None, true)),
            Some("a1".into())
        );
        assert_eq!(
            id(adjacent_filed(
                rows.iter(),
                Archive,
                Some(&rows[0].key),
                true
            )),
            Some("a2".into())
        );
        assert_eq!(
            id(adjacent_filed(
                rows.iter(),
                Archive,
                Some(&rows[2].key),
                true
            )),
            None
        );
        assert_eq!(
            id(adjacent_filed(
                rows.iter(),
                Archive,
                Some(&rows[2].key),
                false
            )),
            Some("a1".into())
        );
        assert_eq!(
            id(adjacent_filed(rows.iter(), Junk, None, false)),
            Some("j1".into())
        );
    }

    #[test]
    fn mailbox_keys_need_command_only() {
        assert_eq!(
            mail_action("0", true, false, false),
            Some(MailAction::Mailbox(0))
        );
        assert_eq!(
            mail_action("9", true, false, false),
            Some(MailAction::Mailbox(9))
        );
        assert_eq!(mail_action("2", true, true, false), None);
        assert_eq!(mail_action("2", true, false, true), None);
        assert_eq!(mail_action("j", true, false, false), None);
        assert_eq!(mail_action("j", false, false, true), None);
        assert_eq!(mail_action("2", false, false, false), None);
        assert_eq!(mail_action("J", false, true, false), None);
    }
}
