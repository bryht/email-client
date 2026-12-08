//! 左栏底部的文件夹区：归档、垃圾邮件和已删除（PLAN 第 2 节“文件夹”）。
//! 这里的邮件不参与按人归组；可以查看原文，并移回收件箱。
use crate::collection::{FiledBatch, MessageKey};
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use crate::mail_html;
use dioxus::prelude::*;
use mail_core::{Email, Mailbox};
use mail_store::SpecialFolder;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub folder: SpecialFolder,
    pub key: MessageKey,
    pub email: Email,
}

/// 合并显示中的邮箱的文件夹区邮件，按时间从新到旧。
pub fn collect<B: AsRef<FiledBatch>>(batches: &[B], shown: &[bool]) -> Vec<Item> {
    let mut items: Vec<Item> = batches
        .iter()
        .enumerate()
        .filter(|(source, _)| crate::collection::is_shown(shown, *source))
        .flat_map(|(source, batch)| {
            batch.as_ref().iter().map(move |(folder, email, id)| Item {
                folder: *folder,
                key: MessageKey {
                    source,
                    id: id.clone(),
                },
                email: email.clone(),
            })
        })
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.email.timestamp.unwrap_or(i64::MIN)));
    items
}

/// 恢复按钮的文字。
pub fn restore_label(folder: SpecialFolder) -> &'static str {
    match folder {
        SpecialFolder::Archive => tr("移回收件箱", "Move to inbox"),
        SpecialFolder::Junk => tr("不是垃圾邮件，移回收件箱", "Not junk, move to inbox"),
        SpecialFolder::Trash => tr("恢复到收件箱", "Restore to inbox"),
    }
}

fn day(email: &Email) -> String {
    crate::dates::short(email.date.as_deref())
}

fn folder_icon(folder: SpecialFolder) -> Icon {
    match folder {
        SpecialFolder::Archive => Icon::Archive,
        SpecialFolder::Junk => Icon::Spam,
        SpecialFolder::Trash => Icon::Trash,
    }
}

fn list(v: &[Mailbox]) -> String {
    v.iter()
        .map(|m| m.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// 三个文件夹入口，再点一次当前入口回到按人列表。
#[component]
pub fn FolderNav(
    items: Vec<Item>,
    active: Option<SpecialFolder>,
    disabled: bool,
    on_open: EventHandler<Option<SpecialFolder>>,
) -> Element {
    rsx! {
        nav { class: "folder-area", aria_label: tr("文件夹", "Folders"),
            for folder in SpecialFolder::ALL {
                {
                    let count = items.iter().filter(|i| i.folder == folder).count();
                    let current = active == Some(folder);
                    rsx! {
                        button {
                            key: "{folder.label()}",
                            class: if current { "folder-entry active" } else { "folder-entry" },
                            aria_pressed: "{current}",
                            aria_label: t!("{}，{count} 封", "{}, {count} messages", folder.label()),
                            disabled,
                            onclick: move |_| on_open.call(if current { None } else { Some(folder) }),
                            Glyph { icon: folder_icon(folder) }
                            span { "{folder.label()}" }
                            if count > 0 { span { class: "folder-count", "{count}" } }
                        }
                    }
                }
            }
        }
    }
}

/// 一个文件夹中的邮件列表。`origins` 按来源邮箱给出地址，只有一个邮箱时为空。
#[component]
pub fn FolderList(
    folder: SpecialFolder,
    items: Vec<Item>,
    picked: Option<MessageKey>,
    origins: Vec<crate::accounts::Mark>,
    /// 自己的地址和别名：自己发出的邮件显示“我 → 收件人”。
    me: Vec<String>,
    on_pick: EventHandler<MessageKey>,
    on_close: EventHandler<()>,
) -> Element {
    let rows: Vec<Item> = items.into_iter().filter(|i| i.folder == folder).collect();
    let title = t!("{} · {} 封", "{} · {}", folder.label(), rows.len());
    rsx! {
        section { class: "conv-list", id: "ld-folder-list", aria_label: "{title}",
            div { class: "conv-list-title folder-title",
                span { "{title}" }
                button { class: "ghost small", onclick: move |_| on_close.call(()), {tr("返回按人列表", "Back to people")} }
            }
            if rows.is_empty() {
                p { class: "search-empty", {t!("“{}”中没有已同步的邮件。", "No synced messages in {}.", folder.label())} }
            }
            for item in rows {
                {
                    let selected = picked.as_ref() == Some(&item.key);
                    let key = item.key.clone();
                    let open = key.clone();
                    let email = &item.email;
                    let (sent, who) = crate::inbox::counterpart(email, &me);
                    rsx! {
                        div {
                            key: "{key.source}:{key.id}",
                            class: if selected { "search-row selected" } else { "search-row" },
                            role: "button", tabindex: "0",
                            aria_label: if sent { t!("打开我发给 {who} 的邮件：{}", "Open my message to {who}: {}", email.subject) } else { t!("打开 {who} 的邮件：{}", "Open message from {who}: {}", email.subject) },
                            onkeydown: move |event| {
                                if event.key() == Key::Named(NamedKey::Enter) || event.key() == Key::Character(" ".into()) {
                                    event.prevent_default();
                                    on_pick.call(key.clone());
                                }
                            },
                            onclick: move |_| on_pick.call(open.clone()),
                            div { class: "search-head",
                                span { class: "conv-names", crate::inbox::DirectionMark { sent } if sent { {t!("我 → {who}", "Me → {who}")} } else { "{who}" } }
                                span { class: "conv-date", "{day(email)}" }
                            }
                            div { class: "search-subject", "{email.subject}" }
                            if let Some(origin) = origins.get(item.key.source) { div { class: "ai-note msg-origin", span { {tr("来源邮箱", "Received in")} } crate::account_view::AccountTag { mark: origin.clone() } } }
                        }
                    }
                }
            }
            p { class: "ai-note search-scope", {tr("只显示同步时间范围内的邮件。", "Only messages within the synced time range are shown.")} }
        }
    }
}

/// 阅读文件夹区中的一封邮件，并可移回收件箱。
#[component]
pub fn FolderReader(
    item: Option<Item>,
    origin: Option<crate::accounts::Mark>,
    can_restore: bool,
    busy: bool,
    status: Option<String>,
    on_restore: EventHandler<MessageKey>,
    /// 这封邮件所在邮箱的本地目录，打开附件时从中读取 MIME 原文。
    #[props(default)]
    dir: Option<std::path::PathBuf>,
) -> Element {
    let Some(item) = item else {
        return rsx! {
            header { class: "mail-header",
                h1 { {tr("文件夹", "Folders")} }
                div { class: "meta", {tr("在左栏选择一封邮件查看原文。", "Choose a message on the left to read it.")} }
            }
            if let Some(status) = status { p { class: "ai-note folder-status", role: "status", "{status}" } }
        };
    };
    let e = &item.email;
    let srcdoc = crate::platform::WEBVIEW.then(|| {
        let inline = crate::inline_images::images(Some(&item.key), dir.as_deref(), &e.html);
        mail_html::email_srcdoc(
            &e.html,
            crate::settings::remote_images(),
            inline.as_deref().map(Vec::as_slice),
        )
    });
    let key = item.key.clone();
    rsx! {
        header { class: "mail-header", id: "ld-folder-reader",
            div {
                h1 { title: "{e.subject}", "{e.subject}" }
                div { class: "meta", {t!("位于“{}”", "In {}", item.folder.label())} }
            }
        }
        div { class: "timeline",
            div { class: "msg active",
                div { class: "msg-head",
                    div {
                        div { class: "meta", b { "From: " } "{e.from}" }
                        if !e.to.is_empty() { div { class: "meta", b { "To: " } "{list(&e.to)}" } }
                        if !e.cc.is_empty() { div { class: "meta", b { "Cc: " } "{list(&e.cc)}" } }
                    }
                    div { class: "conv-date", "{day(e)}" }
                }
                if let Some(mark) = origin { div { class: "meta msg-origin", span { {tr("来源邮箱", "Received in")} } crate::account_view::AccountTag { mark, full: true } } }
                div { class: "folder-actions",
                    if can_restore {
                        button { class: "primary", disabled: busy,
                            onclick: move |_| on_restore.call(key.clone()),
                            if busy { {tr("正在处理……", "Working…")} } else { {restore_label(item.folder)} }
                        }
                    } else {
                        span { class: "ai-note", {tr("连接邮箱账号后才能移回收件箱。", "Connect a mail account to move messages back to the inbox.")} }
                    }
                    if let Some(status) = status { span { class: "ai-note folder-status", role: "status", "{status}" } }
                }
                crate::attachments::AttachmentList {
                    attachments: e.attachments.clone(),
                    message: Some(item.key.clone()),
                    dir,
                }
                if let Some(srcdoc) = srcdoc {
                    div { class: "frame-wrap",
                        iframe {
                            class: "msg-frame",
                            title: t!("邮件正文：{}", "Message body: {}", e.subject),
                            // 与时间线相同：不给任何许可。
                            "sandbox": "",
                            srcdoc: "{srcdoc}",
                        }
                    }
                } else {
                    pre { class: "msg-text", "{e.body}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(subject: &str, date: &str) -> Email {
        Email::parse(
            format!("From: maya@example.com\r\nTo: lin@example.com\r\nSubject: {subject}\r\nDate: {date}\r\n\r\nx").as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn collects_all_mailboxes_newest_first() {
        let items = collect(
            &[
                vec![(
                    SpecialFolder::Archive,
                    email("old", "Mon, 2 Mar 2026 09:00:00 +0000"),
                    "a".into(),
                )],
                vec![(
                    SpecialFolder::Trash,
                    email("new", "Tue, 3 Mar 2026 09:00:00 +0000"),
                    "b".into(),
                )],
            ],
            &[],
        );
        let order: Vec<_> = items
            .iter()
            .map(|i| (i.key.source, i.email.subject.as_str(), i.folder))
            .collect();
        assert_eq!(
            order,
            vec![
                (1, "new", SpecialFolder::Trash),
                (0, "old", SpecialFolder::Archive)
            ]
        );
    }
}
