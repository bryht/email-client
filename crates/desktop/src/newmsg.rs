//! 写新邮件（不是回复）：右栏的新邮件面板、本地草稿、发送，以及来信中 `mailto:` 链接的处理。
//!
//! 来信 HTML 清洗时把 `mailto:` 改写为 [`MAILTO_SCHEME`]。WebView 对 `mailto:` 的导航固定交给
//! 系统邮件程序，自定义协议才会进入应用的导航处理，再经 [`deliver`] 送到界面打开新邮件。
use crate::collection::Source;
use crate::composer::{Composer, EDITOR_ID, js_string, read_dom};
use crate::lang::tr;
use crate::mail_html::{clean_composer_html, escape, html_to_text, text_to_html};
use crate::reply::parse_list;
use dioxus::prelude::*;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use mail_core::Email;
use mail_store::compose::{self as store, NewDraft};
use mail_sync::compose::ReplyDraft;
use mail_sync::credentials::KeyringStore;
use mail_sync::send::{SendReport, SendStatus};
use std::sync::{Mutex, OnceLock};

/// 清洗后的来信里 `mailto:` 链接使用的协议。
pub const MAILTO_SCHEME: &str = "letterdesk-mailto:";

type Channel = (
    UnboundedSender<String>,
    Mutex<Option<UnboundedReceiver<String>>>,
);

fn channel() -> &'static Channel {
    static CHANNEL: OnceLock<Channel> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// WebView 的导航处理：拦截改写过的 `mailto:` 链接，交给界面；其他导航照常处理。
pub fn intercept_navigation(url: &str) -> bool {
    match url.strip_prefix(MAILTO_SCHEME) {
        Some(rest) => {
            let _ = channel().0.unbounded_send(format!("mailto:{rest}"));
            false
        }
        None => true,
    }
}

/// 只能取一次：由界面根组件持有，逐个接收被点击的 `mailto:` 链接。
pub fn take_mailto_receiver() -> Option<UnboundedReceiver<String>> {
    channel().1.lock().ok()?.take()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 按 RFC 6068 解析 `mailto:`：路径和 `to` 是收件人，另支持 `cc`、`subject`、`body`。
/// `bcc` 等其他字段不支持，忽略。
pub fn parse_mailto(url: &str) -> Option<NewDraft> {
    let rest = url
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("mailto:"))
        .map(|_| &url[7..])?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut to = vec![percent_decode(path)];
    let mut cc = Vec::new();
    let mut draft = NewDraft::default();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value);
        match key.to_ascii_lowercase().as_str() {
            "to" => to.push(value),
            "cc" => cc.push(value),
            "subject" => draft.subject = value,
            "body" => draft.html = text_to_html(&value),
            _ => {}
        }
    }
    let join = |list: Vec<String>| {
        list.iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };
    draft.to = join(to);
    draft.cc = join(cc);
    Some(draft)
}

/// 正在编辑的新邮件。保存在邮箱会话层，切换对话、重建界面时保留。
#[derive(Clone, Debug, PartialEq)]
pub struct Compose {
    pub id: String,
    /// 发件邮箱在 `Collection::sources` 中的位置。
    pub source: usize,
    pub draft: NewDraft,
    /// 最近一次写入本地草稿的版本，下次保存时用于核对。
    pub saved: Option<NewDraft>,
    /// 上次未确认发出的结果；Outlook 重试时沿用同一份服务端草稿。
    pub pending: Option<SendReport>,
    /// 同步改写了本地草稿时递增，界面据此重建面板。
    pub version: u64,
}

impl Compose {
    pub fn new(source: usize, mut draft: NewDraft, signature: &str) -> Self {
        let footer = crate::mail_html::signature_html(signature);
        if !footer.is_empty() {
            if draft.forward.is_some() {
                let quote = draft
                    .html
                    .strip_prefix("<p><br></p>")
                    .unwrap_or(&draft.html);
                draft.html = format!("<p><br></p>{footer}{quote}");
            } else {
                draft.html = crate::mail_html::signed_body(&draft.html, &footer);
            }
        }
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            source,
            draft,
            saved: None,
            pending: None,
            version: 0,
        }
    }

    pub fn resume((source, id, draft): (usize, String, NewDraft)) -> Self {
        Self {
            id,
            source,
            saved: Some(draft.clone()),
            draft,
            pending: None,
            version: 0,
        }
    }

    /// 同步之后按本地草稿刷新：内容被服务端版本替换时更新面板；草稿已在别处发出或删除时返回 false。
    pub fn refresh(&mut self, sources: &[Source]) -> Result<bool, String> {
        let Some(dir) = sources
            .get(self.source)
            .and_then(|s| s.directory.as_deref())
        else {
            return Ok(true);
        };
        let stored = store::list(dir)
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|(id, _)| *id == self.id)
            .map(|(_, d)| d);
        match stored {
            Some(d) if Some(&d) != self.saved.as_ref() => {
                self.draft = d.clone();
                self.pending = None;
                self.saved = Some(d);
                self.version += 1;
                Ok(true)
            }
            Some(_) => Ok(true),
            None => Ok(self.saved.is_none()),
        }
    }

    fn is_blank(draft: &NewDraft, signature: &str) -> bool {
        draft.sender.is_none()
            && draft.to.trim().is_empty()
            && draft.cc.trim().is_empty()
            && draft.subject.trim().is_empty()
            && crate::mail_html::empty_signed_body(
                &draft.html,
                &crate::mail_html::signature_html(signature),
            )
    }

    /// 采用面板中屏幕上的内容；转发的原信不随面板变化。
    pub fn apply(&mut self, live: &NewDraft) {
        self.draft = NewDraft {
            forward: self.draft.forward.clone(),
            ..live.clone()
        };
    }

    /// 把当前内容写入发件邮箱目录的本地草稿；全部为空时不保存。
    pub fn store(&mut self, sources: &[Source]) -> Result<(), String> {
        let Some(dir) = sources
            .get(self.source)
            .and_then(|s| s.directory.as_deref())
        else {
            return Ok(());
        };
        let next = (!Self::is_blank(&self.draft, &sources[self.source].signature))
            .then(|| self.draft.clone());
        if next == self.saved {
            return Ok(());
        }
        store::save(dir, &self.id, self.saved.as_ref(), next.as_ref())
            .map_err(|e| e.to_string())?;
        self.saved = next;
        Ok(())
    }

    /// 换发件邮箱：草稿从原邮箱目录移到新邮箱目录。
    pub fn move_to(&mut self, source: usize, sources: &[Source]) -> Result<(), String> {
        if source == self.source {
            return Ok(());
        }
        if let (Some(old), Some(dir)) = (
            self.saved.clone(),
            sources
                .get(self.source)
                .and_then(|s| s.directory.as_deref()),
        ) {
            store::save(dir, &self.id, Some(&old), None).map_err(|e| e.to_string())?;
        }
        self.saved = None;
        self.pending = None;
        let old_signature = crate::mail_html::signature_html(&sources[self.source].signature);
        let (body, current) = crate::mail_html::split_signature(&self.draft.html);
        if current == old_signature {
            let new_signature = crate::mail_html::signature_html(&sources[source].signature);
            self.draft.html = crate::mail_html::signed_body(body, &new_signature);
        }
        self.draft.sender = None;
        self.source = source;
        self.store(sources)
    }

    /// 发出或放弃后删除本地草稿。
    pub fn discard(&mut self, sources: &[Source]) -> Result<(), String> {
        if let (Some(old), Some(dir)) = (
            self.saved.clone(),
            sources
                .get(self.source)
                .and_then(|s| s.directory.as_deref()),
        ) {
            store::save(dir, &self.id, Some(&old), None).map_err(|e| e.to_string())?;
        }
        self.saved = None;
        Ok(())
    }
}

/// 各邮箱目录中尚未发出的新邮件：(邮箱位置, 草稿标识, 内容)。
pub fn saved_drafts(sources: &[Source]) -> Result<Vec<(usize, String, NewDraft)>, String> {
    let mut all = Vec::new();
    for (i, source) in sources.iter().enumerate() {
        if let Some(dir) = &source.directory {
            for (id, draft) in store::list(dir).map_err(|e| e.to_string())? {
                all.push((i, id, draft));
            }
        }
    }
    Ok(all)
}

/// 读取面板中屏幕上看到的内容。`only_idle` 为真时，光标在输入控件中则返回 None。
pub async fn read_panel(only_idle: bool) -> Option<NewDraft> {
    let values = read_dom(&format!(
        "if ({only_idle} && document.activeElement?.closest('input, textarea, select, [contenteditable=true]')) return null;
         const get = id => document.getElementById(id);
         const to = get('new-to'), cc = get('new-cc'), subject = get('new-subject'), editor = get({});
         return to && cc && subject && editor ? [get('new-sender')?.value || '', to.value, cc.value, subject.value, editor.innerHTML] : null;",
        js_string(EDITOR_ID)
    ))
    .await
    .ok()?;
    let [sender, to, cc, subject, raw]: [String; 5] = serde_json::from_value(values).ok()?;
    Some(NewDraft {
        sender: (!sender.is_empty()).then_some(sender),
        to,
        cc,
        subject,
        html: clean_composer_html(&raw),
        forward: None,
    })
}

/// 离开编辑器前保存屏幕上的最后一次输入。后台同步遇到正在输入的字段时延后。
pub async fn save_open(
    mut compose: Signal<Option<Compose>>,
    sources: &[Source],
    only_idle: bool,
) -> Result<bool, String> {
    let Some(id) = compose.peek().as_ref().map(|c| c.id.clone()) else {
        return Ok(true);
    };
    let live = if crate::platform::WEBVIEW {
        let Some(live) = read_panel(only_idle).await else {
            return if only_idle {
                Ok(false)
            } else {
                Err(tr(
                    "无法读取当前草稿，请重试。",
                    "Could not read the current draft. Please try again.",
                )
                .into())
            };
        };
        Some(live)
    } else {
        None
    };
    let mut open = compose.write();
    let Some(state) = open.as_mut().filter(|c| c.id == id) else {
        return Ok(false);
    };
    if let Some(live) = live {
        state.apply(&live);
    }
    state
        .store(sources)
        .map_err(|e| t!("保存草稿失败：{e}", "Could not save the draft: {e}"))?;
    Ok(true)
}

fn sender_label(source: &Source) -> String {
    source.account.as_ref().map_or_else(
        || tr("未配置账号", "No account set up").to_owned(),
        |a| a.address().to_owned(),
    )
}

/// 转发的初始内容：主题加 `Fwd:`，正文为转发分隔行、原信抬头和原信正文（按写信框规则清洗）。
pub fn forward_draft(email: &Email, id: &str) -> NewDraft {
    let list = |v: &[mail_core::Mailbox]| {
        v.iter()
            .map(|m| m.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut header = vec![
        "---------- Forwarded message ---------".to_owned(),
        format!("From: {}", email.from),
    ];
    if let Some(date) = &email.date {
        header.push(format!("Date: {date}"));
    }
    header.push(format!("Subject: {}", email.subject));
    if !email.to.is_empty() {
        header.push(format!("To: {}", list(&email.to)));
    }
    if !email.cc.is_empty() {
        header.push(format!("Cc: {}", list(&email.cc)));
    }
    let header: Vec<String> = header.iter().map(|l| escape(l)).collect();
    let body = if email.html.trim().is_empty() {
        text_to_html(&email.body)
    } else {
        clean_composer_html(&email.html)
    };
    NewDraft {
        subject: mail_sync::compose::forward_subject(&email.subject),
        html: format!("<p><br></p><p>{}</p>{body}", header.join("<br>")),
        forward: Some(id.to_owned()),
        ..Default::default()
    }
}

/// 读取要转发的原信（解析结果、MIME 原文和标识）。
fn forwarded(
    sources: &[Source],
    source: usize,
    id: &str,
) -> Result<crate::mailbox::ForwardSource, String> {
    let dir = sources
        .get(source)
        .and_then(|s| s.directory.as_deref())
        .ok_or(tr(
            "没有本地邮箱，无法转发",
            "There is no local mailbox to forward from",
        ))?;
    crate::mailbox::forward_source(dir, id)
}

fn summary(draft: &NewDraft) -> String {
    let subject = if draft.subject.trim().is_empty() {
        tr("（无主题）", "(no subject)")
    } else {
        draft.subject.trim()
    };
    let to = if draft.to.trim().is_empty() {
        tr("尚未填写收件人", "No recipients yet").to_owned()
    } else {
        t!("致 {}", "to {}", draft.to.trim())
    };
    format!("{subject} · {to}")
}

#[component]
fn SavedMessages(
    list: Vec<(usize, String, NewDraft)>,
    sources: Vec<Source>,
    busy: bool,
    on_open: EventHandler<(usize, String, NewDraft)>,
) -> Element {
    rsx! {
        if !list.is_empty() {
            div { class: "new-saved",
                div { class: "ai-note", {t!("未发草稿（{}）", "Unsent drafts ({})", list.len())} }
                for (source, id, draft) in list {
                    div { key: "{source}:{id}", class: "new-saved-row",
                        span { "{summary(&draft)}" }
                        if sources.len() > 1 { span { class: "ai-note", "{sender_label(&sources[source])}" } }
                        button { class: "ghost small", disabled: busy, aria_label: t!("继续编辑 {}", "Continue editing {}", summary(&draft)),
                            onclick: move |_| on_open.call((source, id.clone(), draft.clone())), {tr("继续编辑", "Continue editing")} }
                    }
                }
            }
        }
    }
}

#[component]
pub fn EmptyInbox(
    sources: Vec<Source>,
    revision: u64,
    busy: bool,
    on_new: EventHandler<()>,
    on_resume: EventHandler<(usize, String, NewDraft)>,
) -> Element {
    let source_list = use_signal(|| sources.clone());
    let saved = use_memo(use_reactive!(|revision| {
        let _ = revision;
        saved_drafts(&source_list.read())
    }));
    rsx! {
        section { class:"empty-welcome",
            span { class: "welcome-mark", crate::icons::Glyph { icon: crate::icons::Icon::Mail } }
            h1 { {tr("还没有邮件对话", "No conversations yet")} }
            p { {tr("收到的来信和已发送的邮件会按联系人显示在这里。", "Mail you receive and send shows up here, grouped by person.")} }
            button { class:"primary", disabled:busy, onclick:move |_|on_new.call(()), {tr("写新邮件", "New message")} }
            match saved() {
                Ok(list) => rsx! { SavedMessages { list, sources, busy, on_open:on_resume } },
                Err(e) => rsx! { p { class:"send-status error", role:"alert", {t!("读取未发草稿失败：{e}", "Could not read unsent drafts: {e}")} } },
            }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct NewMessageProps {
    pub compose: Signal<Option<Compose>>,
    pub sources: Vec<Source>,
    pub my_name: Option<String>,
    pub managed: bool,
    pub syncing: bool,
    /// 发送或同步进行中；为真时界面其他部分不能切换。
    pub busy: Signal<bool>,
    /// 确认发出后调用，触发同步让邮件出现在时间线里。
    pub on_sent: EventHandler<()>,
}

#[component]
pub fn NewMessage(props: NewMessageProps) -> Element {
    let mut compose = props.compose;
    let sources = use_signal(|| props.sources.clone());
    let mut busy = props.busy;
    let initial = use_hook(|| compose.peek().clone().expect("compose is open"));
    let mut content = use_signal(|| clean_composer_html(&initial.draft.html));
    let my_name = use_signal(|| props.my_name.clone());
    // 转发时说明原信附件的去向；找不到原信时提前提示。
    let forward_note = use_hook(|| {
        let id = initial.draft.forward.as_ref()?;
        props.sources.get(initial.source)?.account.as_ref()?;
        Some(match forwarded(&props.sources, initial.source, id) {
            Ok((_, raw, _)) => {
                let count = mail_parser::MessageParser::default()
                    .parse(&raw)
                    .map_or(0, |m| m.attachment_count());
                if count == 0 {
                    (
                        "ai-note",
                        tr(
                            "从收到原信的邮箱转发。",
                            "Forwarded from the mailbox that received the original.",
                        )
                        .to_owned(),
                    )
                } else {
                    (
                        "ai-note",
                        t!(
                            "从收到原信的邮箱转发，原信的 {count} 个附件会一并发出。",
                            "Forwarded from the mailbox that received the original. Its {count} attachment(s) will be sent too."
                        ),
                    )
                }
            }
            Err(e) => (
                "send-status error",
                t!("无法转发：{e}", "Cannot forward: {e}"),
            ),
        })
    });
    let mut error = use_signal(|| None::<String>);
    let mut status = use_signal(|| None::<(&'static str, String, bool)>);
    let mut others = use_signal(|| saved_drafts(&sources.peek()));
    let mut delete_open = use_signal(|| false);
    let mut close_button = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut delete_button = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut return_focus = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut cancel_delete = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut confirm_delete = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let restore_focus = use_callback(move |()| {
        delete_open.set(false);
        let target = return_focus.write().take();
        spawn(async move {
            if let Some(target) = target {
                let _ = target.set_focus(true).await;
            }
        });
    });
    let mut update = move |change: &dyn Fn(&mut Compose)| {
        let mut state = compose.write();
        let Some(state) = state.as_mut() else { return };
        change(state);
        match state.store(&sources.peek()) {
            Ok(()) => error.set(None),
            Err(e) => error.set(Some(t!(
                "本地草稿保存失败：{e}",
                "Could not save the local draft: {e}"
            ))),
        }
    };
    // 空白新邮件先填收件人；预填了正文时编辑器会自行取得焦点。
    let blank_to = initial.draft.to.trim().is_empty();
    use_effect(move || {
        let html = content();
        update(&|c| c.draft.html = html.clone());
    });
    let senders: Vec<(usize, String)> = props
        .sources
        .iter()
        .enumerate()
        .filter(|(_, s)| s.account.is_some())
        .map(|(i, s)| (i, sender_label(s)))
        .collect();
    let current = compose.read().clone();
    let Some(current) = current else {
        return rsx! {};
    };
    let source = &props.sources[current.source];
    let has_directory = source.directory.is_some();
    let has_content = !Compose::is_blank(&current.draft, &source.signature);
    let account = props.sources[current.source].account.as_ref();
    let can_send = account.is_some_and(|a| a.sender(current.draft.sender.as_deref()).is_ok());
    let mut move_mailbox = move |value: String| {
        let Ok(source) = value.parse::<usize>() else {
            return;
        };
        let mut state = compose.write();
        if let Some(c) = state.as_mut() {
            match c.move_to(source, &sources.peek()) {
                Ok(()) if c.draft.html != *content.peek() => {
                    crate::composer::write_editor_html(&c.draft.html);
                    content.set(c.draft.html.clone());
                }
                Ok(()) => (),
                Err(e) => error.set(Some(t!(
                    "切换发件邮箱失败：{e}",
                    "Could not switch the sending mailbox: {e}"
                ))),
            }
        }
        drop(state);
        others.set(saved_drafts(&sources.peek()));
    };
    let managed = props.managed;
    let on_sent = props.on_sent;
    let mut send = move |_: ()| {
        if busy() {
            return;
        }
        let Some(state) = compose.peek().clone() else {
            return;
        };
        let Some(account) = sources
            .peek()
            .get(state.source)
            .and_then(|s| s.account.clone())
        else {
            return;
        };
        let my_name = my_name.peek().clone();
        busy.set(true);
        spawn(async move {
            // 读取屏幕上的内容，最后几个字可能还没有同步到 Rust。
            if !crate::platform::WEBVIEW {
                crate::composer::flush();
                update(&|c| c.draft.html.clone_from(&content.peek()));
            } else if let Some(live) = read_panel(false).await {
                update(&|c| c.apply(&live));
            }
            let Some(state) = compose.peek().clone() else {
                busy.set(false);
                return;
            };
            let html = state.draft.html.clone();
            let text = html_to_text(&html);
            let checked = match (parse_list(&state.draft.to), parse_list(&state.draft.cc)) {
                (Ok(to), Ok(cc)) if to.is_empty() && cc.is_empty() => {
                    Err(tr("请填写收件人。", "Add at least one recipient.").into())
                }
                _ if !crate::mail_html::has_body(&html) => {
                    Err(tr("正文是空的。", "The message body is empty.").into())
                }
                (Ok(to), Ok(cc)) => Ok(ReplyDraft {
                    sender: state.draft.sender.clone(),
                    to,
                    cc,
                    text,
                    html,
                }),
                (Err(e), _) | (_, Err(e)) => Err(e),
            };
            let draft = match checked {
                Ok(draft) => draft,
                Err(e) => {
                    status.set(Some(("error", e, false)));
                    busy.set(false);
                    return;
                }
            };
            status.set(Some((
                "pending",
                tr("正在发送……", "Sending…").into(),
                false,
            )));
            let subject = state.draft.subject.clone();
            let retry = state.pending.clone();
            let forward = state
                .draft
                .forward
                .clone()
                .map(|id| forwarded(&sources.peek(), state.source, &id));
            let dir = sources
                .peek()
                .get(state.source)
                .and_then(|s| s.directory.clone());
            let id = state.id.clone();
            let forward = match forward.transpose() {
                Ok(forward) => forward,
                Err(e) => {
                    status.set(Some((
                        "error",
                        t!("无法转发：{e}", "Cannot forward: {e}"),
                        false,
                    )));
                    busy.set(false);
                    return;
                }
            };
            let (tx, rx) = futures_channel::oneshot::channel();
            std::thread::spawn(move || {
                let result = crate::mailbox::send_new(
                    &account,
                    KeyringStore::for_desktop_account(managed),
                    dir.as_deref(),
                    &id,
                    my_name.as_deref(),
                    &subject,
                    &draft,
                    forward,
                    retry.as_ref(),
                );
                let _ = tx.send(result);
            });
            let (shown, report) = match rx.await {
                Ok(Ok(report)) => (
                    match &report.status {
                        SendStatus::Sent => ("ok", tr("已发送。", "Sent.").to_owned(), false),
                        SendStatus::SentConfirmedAfterError => (
                            "ok",
                            tr(
                                "已发送（连接中断后在“已发送”中核对确认）。",
                                "Sent (confirmed in Sent Items after the connection dropped).",
                            )
                            .to_owned(),
                            false,
                        ),
                        SendStatus::NotSent(e) => {
                            ("error", t!("未发送：{e}", "Not sent: {e}"), true)
                        }
                        SendStatus::MaybeSent(e) => (
                            "warn",
                            t!(
                                "可能已发送：{e}。重试前请先在其他设备上查看“已发送”，以免重复发送。",
                                "May have been sent: {e}. Check Sent Items on another device before retrying so it isn't sent twice."
                            ),
                            true,
                        ),
                    },
                    Some(report),
                ),
                Ok(Err(e)) => (
                    ("error", t!("发送失败：{e}", "Sending failed: {e}"), true),
                    None,
                ),
                Err(_) => (
                    (
                        "error",
                        tr(
                            "后台任务意外结束",
                            "The background task stopped unexpectedly",
                        )
                        .to_owned(),
                        true,
                    ),
                    None,
                ),
            };
            busy.set(false);
            if shown.0 == "ok" {
                let mut state = compose.write();
                if let Some(state) = state.as_mut()
                    && let Err(e) = state.discard(&sources.peek())
                {
                    error.set(Some(t!(
                        "已发送，但删除本地草稿失败：{e}",
                        "Sent, but the local draft could not be deleted: {e}"
                    )));
                    status.set(Some(shown));
                    return;
                }
                *state = None;
                drop(state);
                on_sent.call(());
            } else {
                update(&|c| c.pending = report.clone().filter(|r| r.draft_id.is_some()));
                status.set(Some(shown));
            }
        });
    };
    let open_other = move |(source, id, draft): (usize, String, NewDraft)| {
        if busy() {
            return;
        }
        spawn(async move {
            let sources = sources.peek().clone();
            match save_open(compose, &sources, false).await {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    error.set(Some(e));
                    return;
                }
            }
            compose.set(Some(Compose::resume((source, id, draft))));
        });
    };
    let list = match &*others.read() {
        Ok(list) => list
            .iter()
            .filter(|(_, id, _)| *id != current.id)
            .cloned()
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    let send_disabled = busy() || props.syncing || !can_send;
    let on_send = use_callback(move |()| send(()));
    let send_key = move |event: KeyboardEvent| {
        if !send_disabled && !delete_open() && crate::shortcuts::send_shortcut(&event) {
            event.prevent_default();
            event.stop_propagation();
            on_send.call(());
        }
    };
    rsx! {
        div { class: "new-head",
            h2 { if current.draft.forward.is_some() { {tr("转发", "Forward")} } else { {tr("新邮件", "New message")} } }
            button { class: "ghost small", disabled: busy(),
                onmounted: move |e| close_button.set(Some(e.data())),
                onclick: move |_| {
                spawn(async move {
                    let sources = sources.peek().clone();
                    match save_open(compose, &sources, false).await {
                        Ok(true) => {
                            let unsaved = compose.peek().as_ref().is_some_and(|c| {
                                !has_directory && !Compose::is_blank(&c.draft, &sources[c.source].signature)
                            });
                            if unsaved {
                                return_focus.set(close_button.peek().clone());
                                delete_open.set(true);
                            } else {
                                compose.set(None);
                            }
                        }
                        Err(e) => error.set(Some(e)),
                        _ => {}
                    }
                });
            }, if has_directory && has_content { {tr("保存并关闭", "Save and close")} } else { {tr("关闭", "Close")} } }
            if has_content && has_directory {
                button { class:"ghost small delete-trigger", disabled:busy(),
                    onmounted: move |e| delete_button.set(Some(e.data())),
                    onclick: move |_| {
                        return_focus.set(delete_button.peek().clone());
                        delete_open.set(true);
                    },
                    {tr("删除草稿", "Delete draft")}
                }
            }
        }
        if delete_open() {
            div { class: "account-backdrop",
                section { id:"delete-new-draft", class:"delete-draft-dialog", role:"dialog", aria_modal:"true",
                    aria_labelledby:"delete-draft-title", aria_describedby:"delete-draft-summary",
                    onkeydown: move |e| {
                        if e.key() == Key::Named(NamedKey::Escape) {
                            e.prevent_default();
                            e.stop_propagation();
                            restore_focus.call(());
                        }
                    },
                    h2 { id:"delete-draft-title", {tr("删除这份草稿？", "Delete this draft?")} }
                    div { id:"delete-draft-summary",
                        p { "{summary(&current.draft)}" }
                        if has_directory && account.is_some() {
                            p { {tr("如果这份草稿已同步，下次同步时也会从邮箱草稿箱移除。", "If this draft was synced, it is also removed from the mailbox Drafts folder on the next sync.")} }
                        } else if !has_directory {
                            p { {tr("这份草稿只保存在当前窗口，关闭后无法恢复。", "This draft exists only in this window and can't be recovered once closed.")} }
                        }
                    }
                    div { class:"dialog-actions",
                        button { class:"ghost", r#type:"button",
                            onmounted: move |e: MountedEvent| async move {
                                cancel_delete.set(Some(e.data()));
                                let _ = e.set_focus(true).await;
                            },
                            onkeydown: move |e: KeyboardEvent| {
                                if e.key() == Key::Named(NamedKey::Tab) {
                                    e.prevent_default();
                                    let target = confirm_delete.peek().clone();
                                    spawn(async move {
                                        if !busy() && !props.syncing && let Some(target) = target {
                                            let _ = target.set_focus(true).await;
                                        }
                                    });
                                }
                            },
                            onclick: move |_| restore_focus.call(()),
                            {tr("继续编辑", "Continue editing")}
                        }
                        button { class:"danger-button", r#type:"button", disabled:busy() || props.syncing,
                            onmounted: move |e| confirm_delete.set(Some(e.data())),
                            onkeydown: move |e: KeyboardEvent| {
                                if e.key() == Key::Named(NamedKey::Tab) {
                                    e.prevent_default();
                                    let target = cancel_delete.peek().clone();
                                    spawn(async move {
                                        if let Some(target) = target {
                                            let _ = target.set_focus(true).await;
                                        }
                                    });
                                }
                            },
                            onclick:move |_| {
                                let mut state = compose.write();
                                if let Some(c) = state.as_mut() {
                                    match c.discard(&sources.peek()) {
                                        Ok(()) => *state = None,
                                        Err(e) => {
                                            restore_focus.call(());
                                            error.set(Some(t!("删除草稿失败：{e}", "Could not delete the draft: {e}")));
                                        }
                                    }
                                }
                            },
                            {tr("确认删除", "Delete")}
                        }
                    }
                }
            }
        }
        if let Err(e) = &*others.read() { div { class: "send-status error", {t!("读取未发送的新邮件失败：{e}", "Could not read unsent messages: {e}")} } }
        SavedMessages { list, sources: props.sources.clone(), busy:busy(), on_open:open_other }
        if let Some((class, note)) = forward_note.clone() { div { class: "{class}", "{note}" } }
        if let Some(e) = error() { div { class: "send-status error", "{e}" } }
        div { class: "reply-bar",
            onkeydown: send_key,
            label { class: "field",
                span { {tr("发件人", "From")} }
                if senders.len() > 1 && current.draft.forward.is_none() {
                    if crate::platform::WEBVIEW {
                        select {
                            id: "new-from", disabled: busy(), onchange: move |e| move_mailbox(e.value()),
                            for (i, label) in senders.iter().cloned() {
                                option { value: "{i}", selected: i == current.source, "{label}" }
                            }
                        }
                    } else {
                        crate::platform::NativeSelect { id: "new-from", label: tr("发件人", "From"), disabled: busy(),
                            selected: current.source.to_string(),
                            options: senders.iter().map(|(i, label)| (i.to_string(), label.clone())).collect(),
                            on_select: move_mailbox,
                        }
                    }
                } else {
                    span { class: "new-from", "{sender_label(&props.sources[current.source])}" }
                }
            }
            crate::reply::SenderField {
                id: "new-sender", account: props.sources[current.source].account.clone(),
                selected: current.draft.sender.clone(), busy: busy() || current.pending.as_ref().is_some_and(|r| r.draft_id.is_some()),
                onchange: move |value: Option<String>| update(&|c| c.draft.sender.clone_from(&value)),
            }
            label { class: "field",
                span { {tr("收件人", "To")} }
                input { id: "new-to", disabled: busy(),
                    onmounted: move |e| async move {
                        if blank_to {
                            let _ = e.set_focus(true).await;
                        }
                    },
                    oninput: move |e| { let v = e.value(); update(&|c| c.draft.to = v.clone()); },
                    ..crate::platform::initial_field(&initial.draft.to), }
            }
            label { class: "field",
                span { {tr("抄送", "Cc")} }
                input { id: "new-cc", disabled: busy(),
                    oninput: move |e| { let v = e.value(); update(&|c| c.draft.cc = v.clone()); },
                    ..crate::platform::initial_field(&initial.draft.cc), }
            }
            label { class: "field",
                span { {tr("主题", "Subject")} }
                input { id: "new-subject", disabled: busy(),
                    oninput: move |e| { let v = e.value(); update(&|c| c.draft.subject = v.clone()); },
                    ..crate::platform::initial_field(&initial.draft.subject), }
            }
        }
        div { inert: busy().then_some(""), style: "display:contents", onkeydown: send_key,
            Composer { content, disabled: busy() || props.syncing }
        }
        crate::reply::SendRow {
            disabled: send_disabled,
            busy: busy(),
            has_account: account.is_some(),
            status: status(),
            on_send,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mailto_fields() {
        let draft = parse_mailto(
            "MAILTO:maya@example.com,%20alex@example.com?cc=bob@example.com&Subject=%E5%90%88%E5%90%8C%20v2&body=Line%201%0D%0A%0D%0ALine%202&bcc=hidden@example.com",
        )
        .unwrap();
        assert_eq!(draft.to, "maya@example.com, alex@example.com");
        assert_eq!(draft.cc, "bob@example.com");
        assert_eq!(draft.subject, "合同 v2");
        assert_eq!(draft.html, "<p>Line 1</p><p>Line 2</p>");
        assert_eq!(
            parse_mailto("mailto:?to=a@b.co&to=c@d.co").unwrap().to,
            "a@b.co, c@d.co"
        );
        assert!(parse_mailto("https://example.com").is_none());
        assert_eq!(parse_mailto("mailto:bad%zz").unwrap().to, "bad%zz");
    }

    #[test]
    fn navigation_hands_rewritten_mailto_links_to_the_window() {
        let mut rx = take_mailto_receiver().unwrap();
        assert!(take_mailto_receiver().is_none());
        assert!(intercept_navigation("about:srcdoc"));
        assert!(!intercept_navigation(
            "letterdesk-mailto:maya@example.com?subject=Hi"
        ));
        assert_eq!(rx.try_recv().unwrap(), "mailto:maya@example.com?subject=Hi");
    }

    #[test]
    fn forward_draft_quotes_the_original() {
        let email = Email::parse(
            b"From: Maya <maya@example.com>\r\nTo: lin@example.com\r\nCc: a&b <ab@example.com>\r\nSubject: Re: Plan\r\n\r\nLine <1>",
        )
        .unwrap();
        let draft = forward_draft(&email, "gm-3");
        assert_eq!(draft.subject, "Fwd: Re: Plan");
        assert_eq!(draft.forward.as_deref(), Some("gm-3"));
        assert!(draft.to.is_empty());
        assert!(
            draft
                .html
                .starts_with("<p><br></p><p>---------- Forwarded message ---------<br>From: ")
        );
        assert!(
            draft
                .html
                .contains("Cc: \"a&amp;b\" &lt;ab@example.com&gt;")
                || draft.html.contains("Cc: a&amp;b &lt;ab@example.com&gt;"),
            "{}",
            draft.html
        );
        assert!(draft.html.contains("Line &lt;1&gt;"), "{}", draft.html);
        let signed = Compose::new(0, draft.clone(), "My signature");
        let text = html_to_text(&signed.draft.html);
        assert!(text.starts_with("My signature"), "{text}");
        assert!(
            text.contains("---------- Forwarded message ---------"),
            "{text}"
        );
    }

    #[test]
    fn stores_moves_and_discards_local_drafts() {
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let mut sources: Vec<Source> = [one.path(), two.path()]
            .iter()
            .map(|d| Source {
                account: None,
                directory: Some(d.to_path_buf()),
                signature: String::new(),
            })
            .collect();
        sources[0].signature = "林 & Team".into();
        sources[1].signature = "Lin".into();
        let mut compose = Compose::new(0, NewDraft::default(), &sources[0].signature);
        assert!(compose.draft.html.contains("林 &amp; Team"));
        compose.store(&sources).unwrap();
        assert!(store::list(one.path()).unwrap().is_empty());
        compose.draft.subject = "Plan".into();
        compose.draft.sender = Some("team@example.com".into());
        compose.store(&sources).unwrap();
        assert_eq!(saved_drafts(&sources).unwrap().len(), 1);
        compose.move_to(1, &sources).unwrap();
        assert!(store::list(one.path()).unwrap().is_empty());
        let moved = store::list(two.path()).unwrap().remove(0).1;
        assert_eq!(moved.subject, "Plan");
        assert_eq!(moved.sender, None);
        assert_eq!(html_to_text(&moved.html).trim(), "Lin");
        compose.discard(&sources).unwrap();
        assert!(saved_drafts(&sources).unwrap().is_empty());
    }
}
