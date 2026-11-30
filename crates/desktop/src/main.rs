//! Letterdesk 桌面界面原型。
//!
//! - 左栏：按人列出对话（`conversation::group` 的结果）；
//! - 中间：所选对话的时间线（按话题分隔，来信 HTML 在清洗 + CSP + sandbox iframe 中隔离显示）
//!   与“回复建议”面板；
//! - 右侧：Rust 负责格式与清洗的写信框。
//!
//! 用法：
//!   letterdesk-desktop [--mailbox 目录] [--email 来信.eml ...] [--me 我的地址 ...] [--draft 草稿.txt]
//!                      [--backend claude|ollama|codex] [--model 模型] [--login api-key|subscription]
//!   letterdesk-desktop --selftest     # 加载恶意样例并自动检查，输出 JSON 结果后退出

mod account_panel;
mod accounts;
mod ai_panel;
mod composer;
mod html;
mod inbox;
mod mailbox;
mod reply;
mod selftest;
mod settings;

use accounts::{Accounts, Profile};
use ai::cli::{CliKind, Login};
use ai_panel::{AiPanel, AiSettings};
use composer::{Composer, write_editor_html};
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use inbox::{ConversationList, Timeline, active_message};
use mail_core::Email;
use mail_store::drafts::{self, LocalDraft};
use mail_sync::account::AccountConfig;
use mail_sync::account::LoginMode;
use reply::{ReplyBar, format_list};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const STYLE: &str = include_str!("style.css");
const DEFAULT_EMAIL: &[u8] = include_bytes!("../../../samples/html-newsletter.eml");
const USAGE: &str = "用法：letterdesk-desktop [--mailbox 目录] [--account 账号.json] [--email 来信.eml ...] [--me 我的地址 ...] \
[--draft 草稿.txt] [--backend claude|ollama|codex] [--model 模型] [--login api-key|subscription] \
[--allow-unverified] [--my-name 名字] [--autopilot] [--selftest]";

#[derive(Debug, Clone)]
pub struct Args {
    pub emails: Vec<Email>,
    /// 每封邮件的来源标识（Outlook 使用 Graph ID），与 `emails` 一一对应。
    pub ids: Vec<String>,
    /// `--mailbox` 目录；配置了账号时同步到这里。
    pub mailbox_dir: Option<PathBuf>,
    /// `--account` 账号文件。
    pub account: Option<AccountConfig>,
    /// 自己的地址和别名，用于归组和计算回复对象。
    pub me: Vec<String>,
    /// 启动时放进写信框的草稿（纯文本）。
    pub draft: Option<String>,
    pub ai: AiSettings,
    pub selftest: bool,
    pub restore_account: bool,
}

static ARGS: OnceLock<Args> = OnceLock::new();

fn load_eml(path: &Path) -> Result<Email, String> {
    let raw = std::fs::read(path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    Email::parse(&raw).map_err(|e| format!("无法解析 {}：{e}", path.display()))
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 同步邮箱优先读 SQLite；普通 .eml 目录仍可直接浏览。
pub fn load_mailbox(dir: &Path) -> Result<Vec<(Email, String)>, String> {
    let mut emails = Vec::new();
    let stored = mail_store::visit_mailbox(dir, |key, raw, location| {
        if location.is_some() {
            return;
        }
        match Email::parse(&raw) {
            Ok(email) => {
                // 逻辑键沿用 .eml 扩展名；Graph ID 自身可以包含点或路径分隔符。
                let id = key.rsplit_once('.').map_or(key.as_str(), |(id, _)| id);
                emails.push((email, id.to_owned()));
            }
            Err(e) => eprintln!("跳过 {key}：{e}"),
        }
    })
    .map_err(|e| e.to_string())?;
    if stored {
        return Ok(emails);
    }
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("无法读取目录 {}：{e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("eml")))
        .collect();
    paths.sort();
    for p in paths {
        match load_eml(&p) {
            Ok(e) => emails.push((e, stem(&p))),
            Err(err) => eprintln!("跳过：{err}"),
        }
    }
    Ok(emails)
}

fn parse_args() -> Result<Args, String> {
    let mut emails: Vec<(Email, String)> = Vec::new();
    let mut mailbox_dir: Option<PathBuf> = None;
    let mut account: Option<AccountConfig> = None;
    let mut me: Vec<String> = Vec::new();
    let mut draft_path = None;
    let mut selftest = false;
    let mut ai = AiSettings {
        kind: CliKind::ClaudeCode,
        model: None,
        login: Login::Subscription,
        allow_unverified: false,
        ui_lang: "zh-CN".into(),
        my_name: None,
        autopilot: false,
    };
    let mut it = std::env::args().skip(1);
    let value = |it: &mut std::iter::Skip<std::env::Args>, flag: &str| {
        it.next().ok_or_else(|| format!("{flag} 需要一个值"))
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--email" => {
                let p = PathBuf::from(value(&mut it, "--email")?);
                emails.push((load_eml(&p)?, stem(&p)));
            }
            "--mailbox" => {
                let dir = PathBuf::from(value(&mut it, "--mailbox")?);
                if dir.exists() {
                    emails.extend(load_mailbox(&dir)?);
                }
                mailbox_dir = Some(dir);
            }
            "--account" => {
                let p = PathBuf::from(value(&mut it, "--account")?);
                account = Some(AccountConfig::load(&p).map_err(|e| e.to_string())?);
            }
            "--me" => me.push(value(&mut it, "--me")?),
            "--draft" => draft_path = Some(value(&mut it, "--draft")?),
            "--backend" => {
                ai.kind = match value(&mut it, "--backend")?.as_str() {
                    "claude" => CliKind::ClaudeCode,
                    "ollama" => CliKind::Ollama,
                    "codex" => CliKind::Codex,
                    other => return Err(format!("不支持的 --backend：{other}")),
                }
            }
            "--model" => ai.model = Some(value(&mut it, "--model")?),
            "--login" => {
                ai.login = match value(&mut it, "--login")?.as_str() {
                    "api-key" => Login::ApiKey,
                    "subscription" => Login::Subscription,
                    other => return Err(format!("不支持的 --login：{other}")),
                }
            }
            "--allow-unverified" => ai.allow_unverified = true,
            "--ui-lang" => ai.ui_lang = value(&mut it, "--ui-lang")?,
            "--my-name" => ai.my_name = Some(value(&mut it, "--my-name")?),
            "--autopilot" => ai.autopilot = true,
            "--selftest" => selftest = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}\n{USAGE}")),
        }
    }
    let restore_account = !selftest
        && emails.is_empty()
        && mailbox_dir.is_none()
        && me.is_empty()
        && account.is_none()
        && draft_path.is_none()
        && !ai.autopilot;
    if selftest {
        emails = vec![(
            Email::parse(selftest::MALICIOUS_EMAIL.as_bytes()).map_err(|e| e.to_string())?,
            "selftest".into(),
        )];
    } else if emails.is_empty() && (account.is_none() || mailbox_dir.is_none()) {
        emails.push((
            Email::parse(DEFAULT_EMAIL).map_err(|e| e.to_string())?,
            "sample".into(),
        ));
    }
    if let Some(a) = &account
        && !me.iter().any(|m| m.eq_ignore_ascii_case(a.address()))
    {
        me.push(a.address().to_string());
    }
    let (emails, ids): (Vec<Email>, Vec<String>) = emails.into_iter().unzip();
    let draft = match draft_path {
        Some(p) => Some(std::fs::read_to_string(&p).map_err(|e| format!("无法读取 {p}：{e}"))?),
        None => None,
    };
    Ok(Args {
        emails,
        ids,
        mailbox_dir,
        account,
        me,
        draft,
        ai,
        selftest,
        restore_account,
    })
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("错误：{e}");
            std::process::exit(2);
        }
    };
    let selftest = args.selftest;
    ARGS.set(args).expect("args set once");

    let window = WindowBuilder::new()
        .with_title("Letterdesk")
        .with_inner_size(LogicalSize::new(1280.0, 820.0));
    let mut config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_disable_context_menu(false);
    if selftest {
        config = config.with_custom_head(selftest::HEAD_PROBE.to_string());
    }
    dioxus::LaunchBuilder::desktop()
        .with_cfg(config)
        .launch(App);
}

#[component]
fn App() -> Element {
    let boot = ARGS.get().expect("args");
    let initial = use_hook(Accounts::load);
    let mut all = use_signal(|| initial.clone().unwrap_or_default());
    let mut selected = use_signal(|| {
        boot.restore_account
            .then(|| all.peek().current().cloned())
            .flatten()
    });
    let mut generation = use_signal(|| 0u64);
    let mut dialog = use_signal(|| false);
    let panel = dialog();
    let current = selected();
    let suggested = current
        .is_none()
        .then(|| boot.account.clone().zip(boot.mailbox_dir.clone()))
        .flatten()
        .map(|(account, dir)| Profile {
            account,
            dir: std::path::absolute(&dir).unwrap_or(dir),
        });
    let view = rsx! { MailboxSession {key:"{generation}",profile:current.clone(),dialog} };
    rsx! {
        div { inert:panel.then_some(""), style:"display:contents", {view} }
        if panel {
            if let Err(e)=initial {
                div { class:"account-backdrop",section {class:"account-dialog",role:"dialog",
                    p { "{e}" } button {onclick:move |_|dialog.set(false),"关闭"}
                }}
            } else {
                account_panel::AccountPanel { accounts:all(), active:current.as_ref().map(Profile::key),
                    suggested,
                    on_selected:move |accounts:Accounts| {
                        selected.set(accounts.current().cloned());
                        all.set(accounts);
                        generation += 1;
                        dialog.set(false);
                    },on_close:move |_|dialog.set(false)
                }
            }
        }
    }
}

#[derive(Clone)]
struct SessionConfig {
    account: Option<AccountConfig>,
    mailbox_dir: Option<PathBuf>,
    me: Vec<String>,
}

#[component]
fn MailboxSession(profile: Option<Profile>, dialog: Signal<bool>) -> Element {
    let args = ARGS.get().expect("args");
    let session = use_context_provider(|| {
        Signal::new(match &profile {
            Some(p) => SessionConfig {
                account: Some(p.account.clone()),
                mailbox_dir: Some(p.dir.clone()),
                me: vec![p.account.address().to_owned()],
            },
            None => SessionConfig {
                account: args.account.clone(),
                mailbox_dir: args.mailbox_dir.clone(),
                me: args.me.clone(),
            },
        })
    });
    let mut sync_status = use_signal(|| None::<String>);
    let mut mail = use_signal(|| match &profile {
        Some(p) if p.dir.exists() => match load_mailbox(&p.dir) {
            Ok(messages) => messages.into_iter().unzip(),
            Err(e) => {
                sync_status.set(Some(e));
                (Vec::new(), Vec::new())
            }
        },
        Some(_) => (Vec::new(), Vec::new()),
        None => (args.emails.clone(), args.ids.clone()),
    });
    let conversations = use_memo(move || conversation::group(&mail.read().0, &session.read().me));
    let mut selected = use_signal(|| 0usize);
    let remote_images = use_signal(|| true);

    let mut syncing = use_signal(|| false);
    let mut revision = use_signal(|| 0u64);

    if args.selftest {
        use_future(|| async { selftest::run().await });
    }

    // 同步账号到 --mailbox 目录，然后重新读取。
    let mut tick = use_signal(|| 0u64);
    let mut editor_revision = use_signal(|| 0u64);
    let managed = profile.is_some();
    let sync = use_callback(move |(login, anchor): (LoginMode, Option<String>)| {
        let args = session.peek();
        let (Some(account), Some(dir)) = (args.account.clone(), args.mailbox_dir.clone()) else {
            return;
        };
        if syncing() || *dialog.peek() {
            return;
        }
        syncing.set(true);
        sync_status.set(Some("正在同步……".into()));
        spawn(async move {
            let (tx, rx) = futures_channel::oneshot::channel();
            std::thread::spawn(move || {
                let read_editor = || -> Result<_, mail_store::Error> {
                    anchor
                        .as_ref()
                        .map(|id| Ok((drafts::load(&dir)?.remove(id), drafts::copies(&dir, id)?)))
                        .transpose()
                };
                let before = read_editor();
                let result = mailbox::sync(
                    &account,
                    mail_sync::credentials::KeyringStore::for_desktop_account(managed),
                    &dir,
                    login,
                )
                .map(|r| {
                    let changed =
                        anchor.is_none() || before.is_err() || before.ok() != read_editor().ok();
                    (r, anchor.clone(), changed)
                });
                let _ = tx.send(result);
            });
            match rx.await {
                Ok(Ok((result, anchor, changed))) => {
                    let (emails, ids): (Vec<Email>, Vec<String>) =
                        result.messages.into_iter().unzip();
                    if let Some(id) = anchor
                        && let Some(index) = ids.iter().position(|x| x == &id)
                        && let Some(pos) = conversation::group(&emails, &session.peek().me)
                            .iter()
                            .position(|c| c.messages.contains(&index))
                    {
                        selected.set(pos);
                    }
                    mail.set((emails, ids));
                    if changed || login == LoginMode::Interactive {
                        editor_revision += 1;
                    }
                    sync_status.set(Some(result.status));
                    revision += 1;
                }
                Ok(Err(e)) => sync_status.set(Some(format!("同步失败：{e}"))),
                Err(_) => sync_status.set(Some("同步失败：后台任务意外结束".into())),
            }
            syncing.set(false);
        });
    });

    use_future(move || async move {
        let connected = session.peek().account.is_some() && session.peek().mailbox_dir.is_some();
        let seconds = std::env::var("LETTERDESK_SYNC_INTERVAL_SECONDS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(300);
        if !connected || seconds == 0 || args.selftest {
            return;
        }
        if managed {
            sync.call((LoginMode::SavedOnly, None));
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(seconds.into())).await;
            if *dialog.peek() || *syncing.peek() {
                continue;
            }
            if conversations.peek().is_empty() {
                sync.call((LoginMode::SavedOnly, None));
            } else {
                tick += 1;
            }
        }
    });

    // 选中对话、邮件集合或同步结果变化时，重新定位有未发草稿的原信。
    let open_reply = use_memo(move || {
        let _ = revision();
        let args = session.read();
        let mail = mail.read();
        let convs = conversations.read();
        if convs.is_empty() {
            return (0, None, None);
        }
        let conv = &convs[selected().min(convs.len() - 1)];
        let latest = active_message(conv, &mail.0, &args.me);
        let saved = args
            .mailbox_dir
            .as_deref()
            .map(|dir| Ok::<_, mail_store::Error>((drafts::load(dir)?, drafts::copy_parents(dir)?)))
            .transpose();
        match saved {
            Ok(Some((mut drafts, copies))) => {
                let active = conv
                    .messages
                    .iter()
                    .rev()
                    .copied()
                    .find(|&i| drafts.contains_key(&mail.1[i]) || copies.contains(&mail.1[i]))
                    .unwrap_or(latest);
                (active, drafts.remove(&mail.1[active]), None)
            }
            Ok(None) => (latest, None, None),
            Err(e) => (latest, None, Some(e.to_string())),
        }
    });
    let (active, saved, load_error) = open_reply();
    let mut initial = use_signal(|| {
        if profile.is_none() {
            args.draft.clone()
        } else {
            None
        }
    });
    if conversations.read().is_empty() {
        return rsx! {
            style { {STYLE} }
            section { class:"reader",
                h2 { "邮箱中暂无可浏览的邮件" }
                button { class:"ghost small", disabled:syncing(), onclick: move |_| sync.call((LoginMode::Interactive,None)), "同步" }
                button {class:"ghost small",disabled:syncing(),onclick:move |_|dialog.set(true),"邮箱账号"}
                if let Some(status) = sync_status() { p { "{status}" } }
            }
        };
    }
    let key = mail.read().1[active].clone();
    let view = rsx! {
        MailboxView {
            key: "{key}-{editor_revision}", active, saved, load_error,
            cli_draft: initial(),
            conversations: conversations(), emails: mail.read().0.clone(), active_id: key.clone(),
            selected: selected(), on_select: move |i| { initial.set(None); selected.set(i); },
            syncing: syncing(), sync_status: sync_status(), on_sync: move |mode| { initial.set(None); sync.call((mode,Some(key.clone()))); },
            background_tick:tick(),dialog,managed,
            remote_images,
        }
    };
    // Dioxus 在动态子节点中比较 key，原信变化时需重建编辑器及其异步任务。
    rsx! { {view} }
}

#[component]
fn MailboxView(
    active: usize,
    saved: Option<LocalDraft>,
    load_error: Option<String>,
    cli_draft: Option<String>,
    conversations: Vec<conversation::Conversation>,
    emails: Vec<Email>,
    active_id: String,
    selected: usize,
    on_select: EventHandler<usize>,
    syncing: bool,
    sync_status: Option<String>,
    on_sync: EventHandler<LoginMode>,
    background_tick: u64,
    managed: bool,
    mut dialog: Signal<bool>,
    remote_images: Signal<bool>,
) -> Element {
    let args = ARGS.get().expect("args");
    let session = use_context::<Signal<SessionConfig>>();
    let conv = conversations[selected.min(conversations.len() - 1)].clone();
    let active_email = emails[active].clone();
    let defaults = active_email.reply_all_recipients(&session.peek().me);
    let default_to = use_hook(|| format_list(&defaults.to));
    let default_cc = use_hook(|| format_list(&defaults.cc));
    let mut to = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| default_to.clone(), |d| d.to.clone())
    });
    let mut cc = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| default_cc.clone(), |d| d.cc.clone())
    });
    let mut content = use_signal(|| {
        saved
            .as_ref()
            .map(|d| html::clean_composer_html(&d.html))
            .or_else(|| cli_draft.as_deref().map(html::text_to_html))
            .unwrap_or_default()
    });
    let sending = use_signal(|| false);
    let mut previous = use_signal(|| saved.clone());
    let mut save_error = use_signal(|| load_error.clone());
    let parent = use_hook(|| active_id.clone());
    let persist = use_callback(move |draft: LocalDraft| {
        let config = session.peek();
        let Some(dir) = config.mailbox_dir.as_deref() else {
            return true;
        };
        let changed = draft.to != default_to
            || draft.cc != default_cc
            || !html::html_to_text(&draft.html).trim().is_empty();
        if load_error.is_some() {
            return !changed;
        }
        let next = changed.then_some(draft);
        if previous.peek().as_ref() == next.as_ref() {
            return true;
        }
        match drafts::save(dir, &parent, previous.peek().as_ref(), next.as_ref()) {
            Ok(()) => (),
            Err(e) => {
                save_error.set(Some(e.to_string()));
                return false;
            }
        }
        previous.set(next);
        save_error.set(None);
        true
    });
    use_effect(move || {
        persist.call(LocalDraft {
            to: to(),
            cc: cc(),
            html: content(),
        });
    });
    let mut copies = use_signal(|| {
        session
            .peek()
            .mailbox_dir
            .as_deref()
            .map(|dir| drafts::copies(dir, &active_id))
            .transpose()
    });
    let ai_busy = use_signal(|| false);
    let flush = use_callback(move |draft: LocalDraft| {
        to.set(draft.to.clone());
        cc.set(draft.cc.clone());
        content.set(draft.html.clone());
        persist.call(draft)
    });
    let mut last_tick = use_signal(|| background_tick);
    use_effect(use_reactive!(|(background_tick, syncing)| {
        if *last_tick.peek() == background_tick {
            return;
        }
        last_tick.set(background_tick);
        if syncing || *sending.peek() || *ai_busy.peek() || *dialog.peek() {
            return;
        }
        spawn(async move {
            if let Some(draft) = reply::idle_draft().await
                && !*sending.peek()
                && !*ai_busy.peek()
                && !*dialog.peek()
                && flush.call(draft)
            {
                on_sync.call(LoginMode::SavedOnly);
            }
        });
    }));
    let can_sync = session.peek().account.is_some() && session.peek().mailbox_dir.is_some();
    rsx! {
        style { {STYLE} }
        div { class: "app",
            nav { class: "rail",
                div { class: "rail-item active", "Mail" }
                div { class: "rail-item", "People" }
                div { class: "rail-item", "Calendar" }
                if !args.selftest {
                    button {class:"ghost small account-trigger",disabled:syncing || sending() || ai_busy(),onclick:move |_| {
                        spawn(async move {
                            if let Some(draft)=reply::read_draft().await && flush.call(draft) {dialog.set(true);}
                        });
                    },"邮箱账号"}
                }
            }
            div { class: "conv-col",
                if can_sync {
                    div { class: "sync-bar",
                        button {
                            class: "ghost small",
                            disabled: syncing || sending() || ai_busy(),
                            onclick: move |_| {
                                spawn(async move {
                                    let Some(draft) = reply::read_draft().await else {
                                        save_error.set(Some("读取写信框失败，请重试同步".into()));
                                        return;
                                    };
                                    if flush.call(draft) { on_sync.call(LoginMode::Interactive); }
                                });
                            },
                            if syncing { "同步中…" } else { "同步" }
                        }
                        div {class:"sync-details",
                            if let Some(account)=&session.peek().account {
                                span { class:"ai-note account-address", title:account.address(), "{account.address()}" }
                            }
                            if let Some(s) = sync_status.as_ref() {
                                span { class: "ai-note", "{s}" }
                            }
                        }
                    }
                }
                ConversationList {
                    conversations: conversations.clone(),
                    emails: emails.clone(),
                    me: session.peek().me.clone(),
                    selected,
                    on_select: move |i: usize| {
                        if i != selected && !sending() && !syncing {
                            spawn(async move {
                                let draft = reply::read_draft().await.unwrap_or_else(|| LocalDraft {
                                    to: to(), cc: cc(), html: content(),
                                });
                                content.set(draft.html.clone());
                                to.set(draft.to.clone());
                                cc.set(draft.cc.clone());
                                if persist.call(draft) {
                                    on_select.call(i);
                                }
                            });
                        }
                    },
                }
            }
            section { class: "reader", inert: syncing.then_some(""),
                Timeline {
                    conversation: conv.clone(),
                    emails: emails.clone(),
                    active,
                    remote_images,
                }
                if args.selftest {
                    // 只在自检时出现：不经清洗、只靠 CSP + sandbox 的第二道防线。
                    iframe {
                        id: "ld-raw-frame",
                        class: "email-frame raw",
                        "sandbox": "",
                        srcdoc: html::wrap_email_document(&active_email.html, false),
                    }
                    // 对照组：允许脚本的 iframe 必须能发出消息，证明检测本身有效。
                    iframe {
                        id: "ld-control-frame",
                        class: "email-frame raw",
                        "sandbox": "allow-scripts",
                        srcdoc: "<script>parent.postMessage('control-ran','*')</script>",
                    }
                } else {
                    AiPanel {
                        email: active_email.clone(),
                        settings: args.ai.clone(), busy:ai_busy,
                        content,
                    }
                }
            }
            section { class: "compose", inert: syncing.then_some(""),
                h2 { "回复 {active_email.from.display_name()}" }
                if let Some(err) = save_error.read().as_ref() {
                    div { class: "send-status error", "本地草稿保存失败：{err}" }
                }
                if let Err(e) = &*copies.read() { div { class:"send-status error", "读取本地副本失败：{e}" } }
                if let Ok(Some(items)) = &*copies.read() {
                    for (id, copy) in items.clone() {
                        details { key: "{id}",
                            summary { "本地草稿副本" }
                            div { "收件人 {copy.to}" }
                            div { "抄送 {copy.cc}" }
                            pre { "{html::html_to_text(&copy.html)}" }
                            button { class:"ghost small", disabled: sending() || syncing, onclick: {
                                let parent = active_id.clone();
                                move |_| {
                                    let config=session.peek();
                                    let Some(dir) = config.mailbox_dir.as_deref() else {return};
                                    let parent = parent.clone();
                                    let dir=dir.to_path_buf();
                                    spawn(async move {
                                        let Some(live) = reply::read_draft().await else {return};
                                        if !persist.call(live) {return}
                                        let restored = drafts::restore_copy(&dir,&parent,id,previous.peek().as_ref());
                                        match restored {
                                            Ok(chosen) => {
                                                let clean = html::clean_composer_html(&chosen.html);
                                                write_editor_html(&clean);
                                                reply::reset_recipients(&chosen.to,&chosen.cc);
                                                previous.set(Some(chosen.clone()));
                                                to.set(chosen.to);cc.set(chosen.cc);content.set(clean);
                                                copies.set(drafts::copies(&dir,&parent).map(Some));
                                            }
                                            Err(e)=>save_error.set(Some(e.to_string())),
                                        }
                                    });
                                }
                            }, "使用这份副本" }
                        }
                    }
                }
                ReplyBar {
                    email: active_email.clone(),
                    original_id: active_id.clone(),
                    me: session.peek().me.clone(),
                    my_name: args.ai.my_name.clone(),
                    account: session.peek().account.clone(), mailbox_dir:session.peek().mailbox_dir.clone(), managed,
                    content, to, cc, busy: sending, syncing,
                    on_sent: move |(sent, remote): (LocalDraft, Option<drafts::RemoteDraft>)| {
                        if content() != sent.html || to() != sent.to || cc() != sent.cc {
                            on_sync.call(LoginMode::Interactive);
                            return;
                        }
                        // 已发送：清空写信框，同步后回信出现在时间线里。
                        if let Some(dir) = session.peek().mailbox_dir.as_deref() {
                            let result = drafts::sent(dir,&active_id,previous.peek().as_ref(),remote.as_ref());
                            if let Err(e) = result {
                                save_error.set(Some(e.to_string()));
                                return;
                            }
                            previous.set(None);
                        }
                        write_editor_html("");
                        content.set(String::new());
                        let defaults = active_email.reply_all_recipients(&session.peek().me);
                        to.set(format_list(&defaults.to));
                        cc.set(format_list(&defaults.cc));
                        reply::reset_recipients(&to.peek(), &cc.peek());
                        persist.call(LocalDraft { to: to(), cc: cc(), html: String::new() });
                        on_sync.call(LoginMode::Interactive);
                    },
                }
                div { inert: sending().then_some(""), style: "display:contents", Composer { content } }
            }
        }
    }
}
