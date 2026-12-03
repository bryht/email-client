//! 按人浏览：左栏对话列表与中间的对话时间线（PLAN 第 2 节）。

use crate::html;
use crate::lang::tr;
use conversation::{Conversation, base_subject};
use dioxus::prelude::*;
use mail_core::{Email, Mailbox};
use std::collections::HashSet;

pub fn is_me(m: &Mailbox, me: &[String]) -> bool {
    me.iter().any(|a| a.eq_ignore_ascii_case(m.address.trim()))
}

/// 邮件列表中一封邮件的“对方”：自己发出的是收件人，收到的是发件人。
/// 第一项表示是不是自己发出的；列表中自己发出的显示为“我 → 收件人”。
pub fn counterpart(email: &Email, me: &[String]) -> (bool, String) {
    if !is_me(&email.from, me) {
        return (false, email.from.display_name().to_string());
    }
    let to: Vec<Mailbox> = email.to.iter().filter(|m| !is_me(m, me)).cloned().collect();
    let to = if to.is_empty() {
        tr("我自己", "Me").to_string()
    } else {
        joined_names(&to)
    };
    (true, to)
}

/// 收发方向标记：自己发出的用向外的箭头，收到的用向内的箭头。
/// `label` 为真时在箭头旁写出“发出”或“收到”。
#[component]
pub fn DirectionMark(sent: bool, #[props(default)] label: bool) -> Element {
    let (icon, class, name, short) = if sent {
        (
            crate::icons::Icon::Outgoing,
            "dir sent",
            { tr("我发出的邮件", "Sent by me") },
            { tr("发出", "Sent") },
        )
    } else {
        (
            crate::icons::Icon::Incoming,
            "dir received",
            { tr("收到的邮件", "Received") },
            { tr("收到", "Received") },
        )
    };
    rsx! {
        span { class, title: name, role: "img", aria_label: name,
            span { class: "dir-icon", aria_hidden: "true", dangerous_inner_html: icon.svg() }
            if label { span { aria_hidden: "true", "{short}" } }
        }
    }
}

/// 对话中要回复的那封：最近一封别人发来的邮件；都是自己发的则取最近一封。
pub fn active_message(conv: &Conversation, emails: &[Email], me: &[String]) -> usize {
    conv.messages
        .iter()
        .rev()
        .copied()
        .find(|&i| !is_me(&emails[i].from, me))
        .or(conv.messages.last().copied())
        .unwrap_or(0)
}

fn initials(m: &Mailbox) -> String {
    m.display_name()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into())
}

/// 按地址给头像一个稳定的颜色。
fn avatar_color(m: &Mailbox) -> &'static str {
    const COLORS: [&str; 6] = [
        "#1f5b3f", "#7a4b9c", "#a8571d", "#2f5f8f", "#8f2f4f", "#4f6f2f",
    ];
    let sum: usize = m.normalized().bytes().map(usize::from).sum();
    COLORS[sum % COLORS.len()]
}

fn joined_names(people: &[Mailbox]) -> String {
    people
        .iter()
        .map(|m| m.display_name().to_string())
        .collect::<Vec<_>>()
        .join(tr("、", ", "))
}

#[derive(Props, Clone, PartialEq)]
pub struct ConversationListProps {
    pub scroll_top: Signal<f64>,
    pub unread: Vec<bool>,
    /// 每封邮件下是否有未发的回信草稿，与 `emails` 一一对应。
    #[props(default)]
    pub drafts: Vec<bool>,
    pub conversations: Vec<Conversation>,
    pub emails: Vec<Email>,
    pub me: Vec<String>,
    pub selected: usize,
    pub on_select: EventHandler<usize>,
}

#[component]
pub fn ConversationList(props: ConversationListProps) -> Element {
    let mut scroll_top = props.scroll_top;
    rsx! {
        section { class: "conv-list",
            onscroll: move |event| scroll_top.set(event.scroll_top()),
            onmounted: move |event| async move {
                let top = *scroll_top.peek();
                if top > 0.0 {
                    let _ = event.scroll((0.0, top).into(), ScrollBehavior::Instant).await;
                }
            },
            div { class: "conv-list-title",
                span { {tr("联系人", "People")} }
                span { class: "conv-list-count", "{props.conversations.len()}" }
            }
            for (i, c) in props.conversations.iter().enumerate() {
                {
                    let latest = &props.emails[*c.messages.last().unwrap_or(&0)];
                    let latest_mine = is_me(&latest.from, &props.me);
                    let names = if c.participants.is_empty() {
                        tr("我自己", "Me").to_string()
                    } else {
                        joined_names(&c.participants)
                    };
                    let cc: Vec<Mailbox> = latest
                        .cc
                        .iter()
                        .filter(|m| !is_me(m, &props.me))
                        .cloned()
                        .collect();
                    let second = if cc.is_empty() {
                        base_subject(&latest.subject)
                    } else {
                        format!("Cc {}", joined_names(&cc))
                    };
                    let unread_count = c.messages.iter().filter(|&&i| props.unread.get(i).copied().unwrap_or(false)).count();
                    let has_draft = c.messages.iter().any(|&i| props.drafts.get(i).copied().unwrap_or(false));
                    let on_select = props.on_select;
                    let mut class = String::from("conv-row");
                    if i == props.selected { class.push_str(" selected"); }
                    if unread_count > 0 { class.push_str(" unread"); }
                    let extra = c.participants.len().saturating_sub(2);
                    rsx! {
                        div {
                            key: "{c.id}",
                            class: "{class}",
                            role: "button", tabindex: "0", aria_label: t!("打开与 {names} 的对话", "Open conversation with {names}"),
                            aria_current: (i == props.selected).then_some("true"),
                            title: "{names}",
                            onkeydown: move |event| {
                                if event.key() == Key::Enter || event.key() == Key::Character(" ".into()) { event.prevent_default(); on_select.call(i); }
                            },
                            onclick: move |_| on_select.call(i),
                            div { class: "avatars",
                                for m in c.participants.iter().take(2) {
                                    span {
                                        class: "avatar",
                                        style: "background:{avatar_color(m)}",
                                        "{initials(m)}"
                                    }
                                }
                                if c.participants.is_empty() {
                                    span { class: "avatar", style: "background:#6b6f76", {tr("我", "Me")} }
                                }
                            }
                            div { class: "conv-text",
                                div { class: "conv-names",
                                    "{names}"
                                    if extra > 0 { span { class: "conv-list-count", " +{extra}" } }
                                    if c.forwarded_from.is_some() {
                                        span { class: "tag", {tr("转发", "Forward")} }
                                    }
                                }
                                div { class: "conv-second",
                                    DirectionMark { sent: latest_mine }
                                    if has_draft { span { class: "draft-flag", {tr("草稿 · ", "Draft · ")} } }
                                    "{second}"
                                }
                            }
                            div { class: "conv-meta",
                                span { class: "conv-date", title: "{crate::dates::exact(latest.date.as_deref())}",
                                    "{crate::dates::short(latest.date.as_deref())}" }
                                if unread_count > 0 {
                                    span { class: "unread-badge", aria_label: t!("{unread_count} 封未读", "{unread_count} unread"), "{unread_count}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct TimelineProps {
    pub unread: Vec<bool>,
    pub can_mark_read: bool,
    pub on_read: EventHandler<usize>,
    pub conversation: Conversation,
    pub emails: Vec<Email>,
    /// 自己的地址和别名：自己发出的邮件换一种底色。
    #[props(default)]
    pub me: Vec<String>,
    /// 当前要回复的那封邮件；不带引用历史时直接显示原信排版。
    pub active: usize,
    /// 从搜索结果打开的原信：滚动到这里，不带引用历史时直接显示原信排版。
    pub focus: Option<usize>,
    pub origins: Vec<String>,
    pub on_message: EventHandler<usize>,
    /// 在新邮件面板中转发这封邮件。
    pub on_forward: EventHandler<usize>,
    pub disabled: bool,
    pub remote_images: Signal<bool>,
}

fn list(v: &[Mailbox]) -> String {
    v.iter()
        .map(|m| m.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// 外部图片开关：设置旁说明加载可能向发件人透露阅读时间（PLAN 第 2 节）。
#[component]
pub fn RemoteImagesToggle(remote_images: Signal<bool>) -> Element {
    let mut remote_images = remote_images;
    rsx! {
        label { class: "remote-toggle", title: tr("加载外部图片可能向发件人透露你的阅读时间", "Loading remote images can tell the sender when you read the message"),
            input {
                r#type: "checkbox",
                checked: remote_images(),
                onchange: move |e| remote_images.set(e.checked()),
            }
            {tr("自动加载外部图片", "Load remote images automatically")}
        }
    }
}

#[component]
pub fn Timeline(props: TimelineProps) -> Element {
    let mut expanded = use_signal(HashSet::<usize>::new);
    let conv = &props.conversation;
    let remote_images = props.remote_images;
    let title = if conv.participants.is_empty() {
        tr("我自己", "Me").to_string()
    } else {
        joined_names(&conv.participants)
    };
    let thread_of = |i: usize| conv.threads.iter().position(|t| t.messages.contains(&i));
    // 时间线从新到旧显示，最新一封在最上面。
    let order: Vec<usize> = conv.messages.iter().rev().copied().collect();
    let focus = props.focus;
    use_effect(use_reactive!(|focus| {
        if focus.is_some() {
            document::eval(
                "requestAnimationFrame(() => document.getElementById('ld-found')?.scrollIntoView({block: 'start'}));",
            );
        }
    }));
    let summary = if conv.threads.len() > 1 {
        t!(
            "{} 封邮件 · {} 个话题",
            "{} messages · {} topics",
            conv.messages.len(),
            conv.threads.len()
        )
    } else {
        match conv.messages.len() {
            1 => tr("1 封邮件", "1 message").to_owned(),
            n => t!("{n} 封邮件", "{n} messages"),
        }
    };

    rsx! {
        header { class: "mail-header",
            div {
                h1 { title: "{title}", "{title}" }
                div { class: "meta", "{summary}" }
            }
            RemoteImagesToggle { remote_images }
        }
        div { class: "timeline",
            for (n, &i) in order.iter().enumerate() {
                {
                    let e = &props.emails[i];
                    let thread = thread_of(i);
                    let new_topic = n == 0 || thread_of(order[n - 1]) != thread;
                    let subject = thread.map(|t| conv.threads[t].subject.clone()).unwrap_or_default();
                    let is_active = i == props.active;
                    let is_found = props.focus == Some(i);
                    let mine = is_me(&e.from, &props.me);
                    // 默认显示这封邮件新写的全部内容；带引用历史的可展开“上下文”看原信全文。
                    // 不带引用历史的，正在回复的那封和搜索结果直接显示原信排版。
                    let text = e.new_content();
                    let has_context = e.has_quoted_history();
                    let toggled = expanded.read().contains(&i);
                    let can_toggle = !text.is_empty() && (has_context || !(is_active || is_found));
                    let show_html = toggled || !can_toggle;
                    let toggle_label = match (has_context, toggled) {
                        (true, false) => tr("查看上下文", "Show context"),
                        (true, true) => tr("收起上下文", "Hide context"),
                        (false, false) => tr("查看原格式", "Show original formatting"),
                        (false, true) => tr("收起原格式", "Hide original formatting"),
                    };
                    let srcdoc = html::email_srcdoc(&e.html, remote_images());
                    let unread = props.unread.get(i).copied().unwrap_or(false);
                    let mut class = String::from("msg");
                    if is_found { class.push_str(" found"); } else if is_active { class.push_str(" active"); }
                    class.push_str(if mine { " mine" } else { " received" });
                    rsx! {
                        div { key: "{i}", style: "display:contents",
                            if new_topic {
                                div { class: "topic", {t!("话题：{subject}", "Topic: {subject}")} }
                            }
                            div { class: "{class}",
                                id: if is_found { "ld-found" } else { "" },
                                role: if is_found { "article" } else { "" },
                                aria_label: if is_found { t!("搜索结果：{}", "Search result: {}", e.subject) } else { String::new() },
                                if is_found { div { class: "found-label", {tr("搜索结果", "Search result")} } }
                                div { class: "msg-head",
                                    div { class: "msg-who",
                                        span { class: "avatar", style: "background:{avatar_color(&e.from)}", aria_hidden: "true", "{initials(&e.from)}" }
                                        div { class: "msg-people",
                                            div { class: "msg-from",
                                                b { if mine { {tr("我", "Me")} } else { "{e.from.display_name()}" } }
                                                span { class: "msg-address", "{e.from.address}" }
                                            }
                                            if !e.to.is_empty() || !e.cc.is_empty() {
                                                div { class: "msg-recipients", title: "To: {list(&e.to)}\nCc: {list(&e.cc)}",
                                                    if !e.to.is_empty() { span { class: "k", {tr("致", "to")} } span { "{joined_names(&e.to)}" } }
                                                    if !e.cc.is_empty() { span { class: "k", {tr("抄送", "cc")} } span { "{joined_names(&e.cc)}" } }
                                                }
                                            }
                                        }
                                    }
                                    div { class: "msg-side",
                                        div { class: "msg-when",
                                            DirectionMark { sent: mine, label: true }
                                            span { class: "msg-time", title: "{crate::dates::exact(e.date.as_deref())}", "{crate::dates::long(e.date.as_deref())}" }
                                        }
                                        div { class: "msg-actions",
                                            if unread {
                                                span { class: "unread-pill", {tr("未读", "Unread")} }
                                                if props.can_mark_read {
                                                    button { class:"ghost small", disabled:props.disabled, aria_label:props.origins.get(i).map(|addr|t!("标为已读 · {addr}", "Mark as read · {addr}")), onclick: move |_| props.on_read.call(i), {tr("标为已读", "Mark as read")} }
                                                }
                                            }
                                            // 任何一封都能回复：点击后回信栏改为回复这封。
                                            if !is_active {
                                                button { class: "ghost small msg-reply", disabled: props.disabled,
                                                    aria_label: match props.origins.get(i) { Some(address) => t!("从 {address} 回复 {}", "Reply to {} from {address}", e.subject), None => t!("回复 {}", "Reply to {}", e.subject) },
                                                    onclick: move |_| props.on_message.call(i),
                                                    crate::icons::Glyph { icon: crate::icons::Icon::Reply } {tr("回复", "Reply")} }
                                            }
                                            button { class: "ghost small msg-forward", disabled: props.disabled,
                                                aria_label: t!("转发 {}", "Forward {}", e.subject), onclick: move |_| props.on_forward.call(i),
                                                crate::icons::Glyph { icon: crate::icons::Icon::Forward } {tr("转发", "Forward")} }
                                        }
                                    }
                                }
                                if let Some(address) = props.origins.get(i) {
                                    div { class: "msg-origin",
                                        span { {t!("来源邮箱 {address}", "Received in {address}")} }
                                    }
                                }
                                if show_html {
                                    div { class: "frame-wrap",
                                        iframe {
                                            id: if is_active { "ld-email-frame" } else { "" },
                                            class: "msg-frame",
                                            title: t!("邮件正文：{}", "Message body: {}", e.subject),
                                            // 不给任何许可：不能运行脚本、不能访问父页面、不能弹窗或提交表单。
                                            "sandbox": "",
                                            srcdoc: "{srcdoc}",
                                        }
                                    }
                                } else {
                                    pre { class: "msg-text", "{text}" }
                                }
                                if can_toggle {
                                    button {
                                        class: "ghost small",
                                        aria_expanded: if toggled { "true" } else { "false" },
                                        onclick: move |_| {
                                            let mut set = expanded.write();
                                            if !set.remove(&i) { set.insert(i); }
                                        },
                                        "{toggle_label}"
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

    fn mail(from: &str, to: &str, ts: &str) -> Email {
        let raw = format!("From: {from}\r\nTo: {to}\r\nSubject: s\r\nDate: {ts}\r\n\r\nx");
        Email::parse(raw.as_bytes()).unwrap()
    }

    #[test]
    fn active_message_is_latest_from_someone_else() {
        let emails = vec![
            mail(
                "maya@example.com",
                "lin@example.com",
                "01 Mar 2026 09:00:00 +0000",
            ),
            mail(
                "lin@example.com",
                "maya@example.com",
                "02 Mar 2026 09:00:00 +0000",
            ),
        ];
        let convs = conversation::group(&emails, &["lin@example.com".into()]);
        assert_eq!(
            active_message(&convs[0], &emails, &["LIN@example.com".into()]),
            0
        );
        // 不知道自己的地址时取最近一封。
        assert_eq!(active_message(&convs[0], &emails, &[]), 1);
    }

    #[test]
    fn counterpart_names_the_other_side() {
        let me = ["lin@example.com".to_string()];
        let received = mail(
            "Maya <maya@example.com>",
            "lin@example.com",
            "01 Mar 2026 09:00:00 +0000",
        );
        assert_eq!(counterpart(&received, &me), (false, "Maya".into()));
        let sent = mail(
            "LIN@example.com",
            "Maya <maya@example.com>, lin@example.com",
            "02 Mar 2026 09:00:00 +0000",
        );
        assert_eq!(counterpart(&sent, &me), (true, "Maya".into()));
        let note = mail(
            "lin@example.com",
            "lin@example.com",
            "03 Mar 2026 09:00:00 +0000",
        );
        assert_eq!(counterpart(&note, &me), (true, "Me".into()));
    }

    #[test]
    fn initials_and_colors_are_stable() {
        let m = Mailbox::new(Some("maya patel"), "maya@example.com");
        assert_eq!(initials(&m), "M");
        assert_eq!(avatar_color(&m), avatar_color(&m.clone()));
        assert_eq!(initials(&Mailbox::new(Some("王磊"), "w@example.cn")), "王");
    }
}
