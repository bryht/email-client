//! 回复栏：收件人、抄送（默认“回复所有人”）和“发送”。
//! 发送在后台线程执行；结果按 PLAN 第 1 节“发送中断”显示。

use crate::composer::{EDITOR_ID, js_string, read_dom};
use crate::lang::tr;
use crate::mail_html::{clean_composer_html, html_to_text};
use dioxus::prelude::*;
use futures_channel::oneshot;
use mail_core::{Email, Mailbox};
use mail_store::drafts::LocalDraft;
use mail_sync::account::AccountConfig;
use mail_sync::compose::ReplyDraft;
use mail_sync::credentials::KeyringStore;
use mail_sync::send::SendStatus;

/// 取同一时刻用户看到的收件人与正文，用于切换对话和发送前的最后一次保存。
pub async fn read_draft() -> Option<LocalDraft> {
    snapshot(false).await
}

pub async fn idle_draft() -> Option<LocalDraft> {
    snapshot(true).await
}

async fn snapshot(only_idle: bool) -> Option<LocalDraft> {
    let values = read_dom(&format!("if ({only_idle} && document.activeElement?.closest('input, textarea, select, [contenteditable=true], .ai-panel')) return null; const to = document.getElementById('reply-to'), cc = document.getElementById('reply-cc'), editor = document.getElementById({}); return to && cc && editor ? [document.getElementById('reply-sender')?.value || '', to.value, cc.value, editor.innerHTML] : null;",
        js_string(EDITOR_ID)
    )).await.ok()?;
    let [sender, to, cc, raw]: [String; 4] = serde_json::from_value(values).ok()?;
    Some(LocalDraft {
        sender: (!sender.is_empty()).then_some(sender),
        to,
        cc,
        html: clean_composer_html(&raw),
    })
}

/// `Maya Patel <maya@example.com>, alex@example.com` → 地址列表。
pub fn parse_list(s: &str) -> Result<Vec<Mailbox>, String> {
    s.split([',', ';', '，', '；'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (name, addr) = match (p.rfind('<'), p.rfind('>')) {
                (Some(a), Some(b)) if a < b => {
                    (Some(p[..a].trim().trim_matches('"')), p[a + 1..b].trim())
                }
                _ => (None, p),
            };
            let valid = addr
                .split_once('@')
                .is_some_and(|(l, d)| !l.is_empty() && d.contains('.'));
            if valid {
                Ok(Mailbox::new(name.filter(|n| !n.is_empty()), addr))
            } else {
                Err(t!("地址无效：{p}", "Invalid address: {p}"))
            }
        })
        .collect()
}

pub fn format_list(list: &[Mailbox]) -> String {
    list.iter()
        .map(|m| {
            if m.name
                .as_ref()
                .is_some_and(|s| s.contains([',', ';', '，', '；']))
            {
                m.address.clone()
            } else {
                m.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
pub fn SenderField(
    id: &'static str,
    account: Option<AccountConfig>,
    selected: Option<String>,
    busy: bool,
    onchange: EventHandler<Option<String>>,
) -> Element {
    let aliases = account.as_ref().map_or(&[][..], AccountConfig::aliases);
    if aliases.is_empty() && selected.is_none() {
        return rsx! {};
    }
    let primary = account
        .as_ref()
        .map_or(tr("主地址", "Primary address"), AccountConfig::address);
    let unavailable = selected
        .as_ref()
        .filter(|s| !aliases.iter().any(|a| a.eq_ignore_ascii_case(s)));
    if !crate::platform::WEBVIEW {
        let mut options = vec![(String::new(), primary.to_owned())];
        options.extend(aliases.iter().map(|alias| (alias.clone(), alias.clone())));
        if let Some(address) = unavailable {
            options.push((
                address.clone(),
                t!(
                    "{address}（此账号尚未配置）",
                    "{address} (account not set up)"
                ),
            ));
        }
        let selected = selected
            .as_ref()
            .and_then(|current| {
                options
                    .iter()
                    .find(|(value, _)| value.eq_ignore_ascii_case(current))
            })
            .map_or_else(String::new, |(value, _)| value.clone());
        return rsx! {
            div { class: "field",
                span { {tr("发件地址", "From")} }
                crate::platform::NativeSelect { id, label: tr("发件地址", "From"), options, selected,
                    disabled: busy || account.is_none(),
                    on_select: move |value: String| onchange.call((!value.is_empty()).then_some(value)),
                }
            }
        };
    }
    rsx! {
        label { class: "field",
            span { {tr("发件地址", "From")} }
            select { id, aria_label: tr("发件地址", "From"), disabled: busy || account.is_none(),
                onchange: move |e| { let value = e.value(); onchange.call((!value.is_empty()).then_some(value)); },
                option { value: "", selected: selected.is_none(), "{primary}" }
                for alias in aliases {
                    option { key: "{alias}", value: "{alias}", selected: selected.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(alias)), "{alias}" }
                }
                if let Some(address) = unavailable {
                    option { value: "{address}", selected: true, {t!("{address}（此账号尚未配置）", "{address} (account not set up)")} }
                }
            }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct ReplyBarProps {
    pub email: Email,
    /// 原信在同步目录中的文件名（不含扩展名），Outlook 用它找到原信。
    pub original_id: String,
    pub me: Vec<String>,
    pub my_name: Option<String>,
    pub account: Option<AccountConfig>,
    pub mailbox_dir: Option<std::path::PathBuf>,
    /// 写信框内容（清洗后的 HTML）。
    pub content: Signal<String>,
    pub sender: Signal<Option<String>>,
    pub to: Signal<String>,
    pub cc: Signal<String>,
    /// 恢复另一份草稿或发出后，按新的收件人重新创建输入框。
    pub recipients_revision: u64,
    pub busy: Signal<bool>,
    pub syncing: bool,
    pub managed: bool,
    /// 确认已发送后调用（例如触发同步，让回信出现在时间线里）。
    pub on_sent: EventHandler<(LocalDraft, Option<mail_store::drafts::RemoteDraft>)>,
    /// 写信框：放在收件人和“发送”之间。
    pub children: Element,
}

#[component]
pub fn ReplyBar(props: ReplyBarProps) -> Element {
    let mut sender = props.sender;
    let mut to = props.to;
    let mut cc = props.cc;
    // (样式, 文字, 是否可重试)
    let mut status = use_signal(|| None::<(&'static str, String, bool)>);
    let mut busy = props.busy;
    let email = use_signal(|| props.email.clone());
    let account = use_signal(|| props.account.clone());
    let mut content = props.content;
    let on_sent = props.on_sent;
    let original_id = use_signal(|| props.original_id.clone());
    let my_name = use_signal(|| props.my_name.clone());

    let mailbox_dir = use_signal(|| props.mailbox_dir.clone());
    let managed = props.managed;
    let mut send = move || {
        if busy() {
            return;
        }
        let Some(account) = account.read().clone() else {
            return;
        };
        let original = email.read().clone();
        let original_id = original_id.read().clone();
        let my_name = my_name.read().clone();
        let dir = mailbox_dir.peek().clone();
        busy.set(true);
        spawn(async move {
            // 发送时直接读取编辑区，保证发出的就是屏幕上看到的内容（最后几个字可能还没同步）。
            let live = if crate::platform::WEBVIEW {
                read_draft().await
            } else {
                None
            };
            let snapshot = live.unwrap_or_else(|| LocalDraft {
                sender: sender(),
                to: to(),
                cc: cc(),
                html: content(),
            });
            sender.set(snapshot.sender.clone());
            let html = snapshot.html.clone();
            content.set(html.clone());
            to.set(snapshot.to.clone());
            cc.set(snapshot.cc.clone());
            let text = html_to_text(&html);
            let fail = |msg: String| (Some(("error", msg, false)), None);
            let checked = if !crate::mail_html::has_body(&html) {
                fail(tr("写信框是空的。", "The message is empty.").into())
            } else {
                match (parse_list(&to.read()), parse_list(&cc.read())) {
                    (Ok(t), Ok(c)) if t.is_empty() && c.is_empty() => {
                        fail(tr("请填写收件人。", "Add at least one recipient.").into())
                    }
                    (Ok(t), Ok(c)) => (
                        None,
                        Some(ReplyDraft {
                            sender: snapshot.sender.clone(),
                            to: t,
                            cc: c,
                            text,
                            html,
                        }),
                    ),
                    (Err(e), _) | (_, Err(e)) => fail(e),
                }
            };
            let draft = match checked {
                (_, Some(draft)) => draft,
                (shown, None) => {
                    status.set(shown);
                    busy.set(false);
                    return;
                }
            };
            status.set(Some((
                "pending",
                tr("正在发送……", "Sending…").into(),
                false,
            )));
            let (tx, rx) = oneshot::channel();
            std::thread::spawn(move || {
                let result = crate::mailbox::send(
                    &account,
                    KeyringStore::for_desktop_account(managed),
                    dir.as_deref(),
                    &original,
                    &original_id,
                    my_name.as_deref(),
                    &draft,
                );
                let _ = tx.send(result);
            });
            let result = rx.await;
            let remote = result
                .as_ref()
                .ok()
                .and_then(|r| r.as_ref().ok())
                .and_then(|(_, remote)| remote.clone());
            let shown = match result {
                Ok(Ok((report, _))) => match report.status {
                    SendStatus::Sent => Some(("ok", tr("已发送。", "Sent.").to_string(), false)),
                    SendStatus::SentConfirmedAfterError => Some((
                        "ok",
                        tr(
                            "已发送（连接中断后在“已发送”中核对确认）。",
                            "Sent (confirmed in Sent Items after the connection dropped).",
                        )
                        .to_string(),
                        false,
                    )),
                    SendStatus::NotSent(e) => {
                        Some(("error", t!("未发送：{e}", "Not sent: {e}"), true))
                    }
                    SendStatus::MaybeSent(e) => Some((
                        "warn",
                        t!(
                            "可能已发送：{e}。重试前请先在其他设备上查看“已发送”，以免重复发送。",
                            "May have been sent: {e}. Check Sent Items on another device before retrying so it isn't sent twice."
                        ),
                        true,
                    )),
                },
                Ok(Err(e)) => Some(("error", t!("发送失败：{e}", "Sending failed: {e}"), true)),
                Err(_) => Some((
                    "error",
                    tr(
                        "后台任务意外结束",
                        "The background task stopped unexpectedly",
                    )
                    .to_string(),
                    true,
                )),
            };
            let sent = shown.as_ref().is_some_and(|(kind, _, _)| *kind == "ok");
            status.set(shown);
            busy.set(false);
            if sent {
                on_sent.call((snapshot, remote));
            }
        });
    };

    let has_account = props.account.is_some();
    let sender_available = props
        .account
        .as_ref()
        .is_some_and(|a| a.sender(sender().as_deref()).is_ok());
    let recipients_revision = props.recipients_revision;
    let disabled = busy() || props.syncing || !sender_available;
    let on_send = use_callback(move |()| send());
    let send_key = move |event: KeyboardEvent| {
        if !disabled && crate::shortcuts::native_send(&event) {
            event.prevent_default();
            event.stop_propagation();
            on_send.call(());
        }
    };
    rsx! {
        div { class: "reply-bar",
            onkeydown: send_key,
            SenderField { id: "reply-sender", account: props.account.clone(), selected: sender(), busy: busy(), onchange: move |v| sender.set(v) }
            RecipientFields { key: "{recipients_revision}", to, cc, disabled: busy() }
        }
        if crate::platform::WEBVIEW {
            {props.children}
        } else {
            div { style: "display:contents", onkeydown: send_key, {props.children} }
        }
        SendRow {
            disabled,
            busy: busy(),
            has_account,
            status: status.read().clone(),
            on_send,
        }
    }
}

#[component]
fn RecipientFields(mut to: Signal<String>, mut cc: Signal<String>, disabled: bool) -> Element {
    // Rust 记录每次输入；渲染器保留正在输入的值和选区，避免异步重绘覆盖新字符。
    let initial_to = use_hook(|| to.peek().clone());
    let initial_cc = use_hook(|| cc.peek().clone());
    rsx! {
        label { class: "field",
            span { {tr("收件人", "To")} }
            input { id: "reply-to", disabled, aria_label: tr("收件人", "To"), oninput: move |e| to.set(e.value()),
                ..crate::platform::initial_field(&initial_to), }
        }
        label { class: "field",
            span { {tr("抄送", "Cc")} }
            input { id: "reply-cc", disabled, aria_label: tr("抄送", "Cc"), oninput: move |e| cc.set(e.value()),
                ..crate::platform::initial_field(&initial_cc), }
        }
    }
}

/// 写信框下方的操作行：发送、发送结果和重试，以及快捷键提示。回信和新邮件共用。
#[component]
pub fn SendRow(
    disabled: bool,
    busy: bool,
    has_account: bool,
    /// (样式, 文字, 是否可重试)
    status: Option<(&'static str, String, bool)>,
    on_send: EventHandler<()>,
) -> Element {
    use crate::icons::{Glyph, Icon, SEND_SHORTCUT};
    rsx! {
        div { class: "send-row",
            button {
                class: "primary",
                "data-send": "",
                disabled,
                aria_label: if busy { tr("发送中…", "Sending…") } else { tr("发送", "Send") },
                title: if !has_account { tr("未连接邮箱账号，无法发送", "No mail account connected, so this can't be sent").to_owned() }
                    else { t!("发送（{SEND_SHORTCUT}）", "Send ({SEND_SHORTCUT})") },
                onclick: move |_| on_send.call(()),
                Glyph { icon: Icon::Send }
                if busy { {tr("发送中…", "Sending…")} } else { {tr("发送", "Send")} }
            }
            if !has_account {
                span { class: "ai-note", {tr("未连接邮箱账号，可以撰写，但不能发送。", "No mail account connected. You can write, but not send.")} }
            }
            if let Some((kind, text, retry)) = status {
                span { class: "send-status {kind}", role: "status", "{text}" }
                if retry && !busy {
                    button { class: "ghost", onclick: move |_| on_send.call(()), {tr("重试", "Retry")} }
                }
            }
            if crate::platform::WEBVIEW && has_account && !busy {
                span { class: "send-hint", kbd { "{SEND_SHORTCUT}" } {tr(" 发送", " to send")} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_recipient_lists() {
        let list = parse_list("Maya Patel <maya@example.com>, alex@example.com").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].display_name(), "Maya Patel");
        assert_eq!(list[1].address, "alex@example.com");
        assert!(parse_list("not-an-address").is_err());
        assert!(parse_list("  ").unwrap().is_empty());
        let round = format_list(&list);
        assert_eq!(parse_list(&round).unwrap(), list);
    }
}
