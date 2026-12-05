//! “回复建议”面板：分析来信、点选方向、流式生成草稿到写信框；
//! 已有草稿时改选项，显示修改对比，由用户采用或放弃。
//! 来信提到日程时列出来，可一键交给系统日历应用（见 [`crate::event`]）。
//!
//! 模型调用是阻塞的，放在后台线程执行，结果经通道回到界面。

use crate::ai_settings::AiConnection;
use crate::composer::{EDITOR_ID, js_string, read_dom, write_editor_html};
use crate::html::{clean_composer_html, html_to_text, merge_formatting, text_to_html};
use crate::lang::tr;
use crate::settings::Settings;
use ai::{
    AiError, Analysis, Answer, Assistant, Backend, Decision, DiffSpan, Draft, DraftBasis,
    DraftRequest, Revision, Tone,
};
use dioxus::prelude::*;
use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use mail_core::APP_NAME;
use mail_core::Email;

/// AI 设置：所用连接，以及来自命令行参数的界面选项。
#[derive(Debug, Clone, PartialEq)]
pub struct AiSettings {
    pub conn: AiConnection,
    pub allow_unverified: bool,
    /// AI 写摘要、问题和回译所用的语言；为空时跟随界面语言（`--ui-lang` 指定时固定）。
    pub ui_lang: Option<String>,
    pub my_name: Option<String>,
    /// 自动演示：分析后为每个问题选第一个选项并生成草稿（用于截图和演示）。
    pub autopilot: bool,
}

impl AiSettings {
    /// 设置文件中区分连接的标识，例如 `claude`、`ollama:qwen3`。
    pub fn connection_key(&self) -> String {
        self.conn.connection_key()
    }

    /// 来信内容是否会离开这台电脑。
    pub fn is_cloud(&self) -> bool {
        self.conn.is_cloud()
    }

    fn uses_subscription(&self) -> bool {
        self.conn.uses_subscription()
    }

    fn assistant(&self) -> Result<Assistant<Box<dyn Backend>>, AiError> {
        Ok(Assistant::new(
            self.conn.backend(self.allow_unverified)?,
            self.ui_lang
                .clone()
                .unwrap_or_else(|| crate::lang::current().code().to_owned()),
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Idle,
    Analyzing,
    Ready,
    Failed(String),
}

enum Msg {
    Body(String),
    Drafted(Result<(Draft, DraftBasis), String>),
    Revised(Result<(Revision, DraftBasis), String>),
}

/// 当前选择的快照，在后台线程里组装 `DraftRequest`。
#[derive(Clone)]
struct Job {
    email: Email,
    analysis: Analysis,
    answers: Vec<Answer>,
    note: String,
    tone: Option<Tone>,
    settings: AiSettings,
}

impl Job {
    fn request(&self) -> DraftRequest<'_> {
        DraftRequest {
            email: &self.email,
            analysis: &self.analysis,
            answers: &self.answers,
            note: Some(self.note.as_str()).filter(|n| !n.trim().is_empty()),
            tone: self.tone,
            draft_lang: None,
            my_name: self.settings.my_name.as_deref(),
        }
    }
}

fn set_answer(answers: &mut Vec<Answer>, question_id: &str, decision: Option<Decision>) {
    answers.retain(|a| a.question_id != question_id);
    if let Some(decision) = decision {
        answers.push(Answer {
            question_id: question_id.to_string(),
            decision,
        });
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct AiPanelProps {
    pub email: Email,
    pub settings: AiSettings,
    /// 写信框内容（清洗后的 HTML），与写信框共用。
    pub content: Signal<String>,
    pub busy: Signal<bool>,
    /// 打开“设置 › AI 设置”。
    pub on_settings: EventHandler<()>,
    /// 回信所用的账号和邮箱目录：Outlook 和 Google 登录的 Gmail 账号可把日程直接加入账号日历。
    #[props(default)]
    pub account: Option<mail_sync::account::AccountConfig>,
    #[props(default)]
    pub mailbox_dir: Option<std::path::PathBuf>,
    #[props(default)]
    pub managed: bool,
}

/// 一项日程“加入日历”的状态。
#[derive(Debug, Clone, PartialEq)]
enum Added {
    Working,
    /// 已直接写入账号日历。
    Saved(String),
    /// 已交给系统日历应用（附带说明，例如为何没有直接写入）。
    Opened(String),
    Failed(String),
}

/// 生成 `.ics` 并用系统默认日历应用打开。
fn open_ics(event: &mail_sync::calendar::NewEvent, note: &str) -> Added {
    match crate::event::write_ics(event, &crate::event::ics_dir())
        .and_then(|path| crate::event::open_with_default_app(&path))
    {
        Ok(()) => Added::Opened(t!(
            "{note}已交给系统日历应用，请在弹出的窗口中确认保存。",
            "{note}Sent to your calendar app. Confirm saving in the window that opens."
        )),
        Err(e) => Added::Failed(e),
    }
}

#[component]
pub fn AiPanel(props: AiPanelProps) -> Element {
    let email = use_signal(|| props.email.clone());
    let settings = use_signal(|| props.settings.clone());
    let mut content = props.content;

    let mut phase = use_signal(|| Phase::Idle);
    let mut analysis = use_signal(|| None::<Analysis>);
    let mut answers = use_signal(Vec::<Answer>::new);
    let mut note = use_signal(String::new);
    let mut tone = use_signal(|| None::<Tone>);
    let mut busy = props.busy;
    let mut error = use_signal(|| None::<String>);
    let mut basis = use_signal(|| None::<DraftBasis>);
    let mut back_translation = use_signal(|| None::<String>);
    let mut pending = use_signal(|| None::<(Revision, DraftBasis)>);
    // 每项日程“加入日历”的状态：(序号, 状态)。
    let mut added = use_signal(Vec::<(usize, Added)>::new);
    // 能直接写入日历的账号；应用专用密码的 Gmail 账号只能导出 `.ics`。
    let direct = match (&props.account, &props.mailbox_dir) {
        (
            Some(
                a @ (mail_sync::account::AccountConfig::Outlook { .. }
                | mail_sync::account::AccountConfig::Gmail {
                    google_oauth: true, ..
                }),
            ),
            Some(dir),
        ) => Some((a.clone(), dir.clone())),
        _ => None,
    };
    let calendar_name = match &direct {
        Some((mail_sync::account::AccountConfig::Outlook { .. }, _)) => "Outlook",
        _ => "Google",
    };
    let direct_address = direct.as_ref().map(|(a, _)| a.address().to_owned());
    let has_direct = direct.is_some();
    let managed = props.managed;
    // 自动分析：None 表示还没问过用户。
    let mut auto = use_signal(|| {
        Settings::load()
            .auto_analyze
            .get(&props.settings.connection_key())
            .copied()
    });

    let mut analyze = move || {
        phase.set(Phase::Analyzing);
        error.set(None);
        let email = email.read().clone();
        let settings = settings.read().clone();
        spawn(async move {
            let (tx, rx) = oneshot::channel();
            std::thread::spawn(move || {
                let result = settings
                    .assistant()
                    .and_then(|a| a.analyze(&email))
                    .map_err(|e| e.to_string());
                let _ = tx.send(result);
            });
            match rx.await {
                Ok(Ok(a)) => {
                    analysis.set(Some(a));
                    added.set(Vec::new());
                    answers.set(Vec::new());
                    basis.set(None);
                    pending.set(None);
                    phase.set(Phase::Ready);
                }
                Ok(Err(e)) => phase.set(Phase::Failed(e)),
                Err(_) => phase.set(Phase::Failed(
                    tr(
                        "后台任务意外结束",
                        "The background task stopped unexpectedly",
                    )
                    .into(),
                )),
            }
        });
    };

    let mut generate = move || {
        let Some(analysis_now) = analysis.read().clone() else {
            return;
        };
        let job = Job {
            email: email.read().clone(),
            analysis: analysis_now,
            answers: answers.read().clone(),
            note: note.read().clone(),
            tone: tone(),
            settings: settings.read().clone(),
        };
        let base = basis.read().clone();
        let current_html = content.peek().clone();
        let (body, signature) = crate::html::split_signature(&current_html);
        let current = html_to_text(body);
        let signature = signature.to_owned();
        busy.set(true);
        error.set(None);
        pending.set(None);

        let (tx, mut rx) = mpsc::unbounded::<Msg>();
        std::thread::spawn(move || {
            let req = job.request();
            let assistant = match job.settings.assistant() {
                Ok(a) => a,
                Err(e) => {
                    let _ = tx.unbounded_send(Msg::Drafted(Err(e.to_string())));
                    return;
                }
            };
            match base {
                // 还没有草稿：流式生成，正文边生成边写进写信框。
                None => {
                    let body_tx = tx.clone();
                    let result = assistant.draft_streaming(&req, &mut |body| {
                        let _ = body_tx.unbounded_send(Msg::Body(body.to_string()));
                    });
                    let msg = result.map(|d| (d, req.basis())).map_err(|e| e.to_string());
                    let _ = tx.unbounded_send(Msg::Drafted(msg));
                }
                // 已有草稿（可能含手改）：整篇改写，只改动变化了的决定，再由用户确认。
                Some(base) => {
                    let result = assistant.revise(&req, &current, &base);
                    let msg = result.map(|r| (r, req.basis())).map_err(|e| e.to_string());
                    let _ = tx.unbounded_send(Msg::Revised(msg));
                }
            }
        });

        spawn(async move {
            while let Some(msg) = rx.next().await {
                match msg {
                    Msg::Body(body) => write_editor_html(&crate::html::signed_body(
                        &text_to_html(crate::html::without_generated_signature(&body, &signature)),
                        &signature,
                    )),
                    Msg::Drafted(Ok((draft, new_basis))) => {
                        let html = crate::html::signed_body(
                            &text_to_html(crate::html::without_generated_signature(
                                &draft.body,
                                &signature,
                            )),
                            &signature,
                        );
                        write_editor_html(&html);
                        content.set(html);
                        back_translation.set(draft.back_translation);
                        basis.set(Some(new_basis));
                    }
                    Msg::Revised(Ok(rev)) => {
                        if rev.0.is_unchanged() {
                            error.set(Some(
                                tr(
                                    "改写结果与当前草稿相同。",
                                    "The rewrite is the same as the current draft.",
                                )
                                .into(),
                            ));
                        } else {
                            pending.set(Some(rev));
                        }
                    }
                    Msg::Drafted(Err(e)) | Msg::Revised(Err(e)) => error.set(Some(e)),
                }
            }
            busy.set(false);
        });
    };

    let mut accept = move || {
        let Some((rev, new_basis)) = pending.take() else {
            return;
        };
        // 没变的段落沿用原来的格式，只重建改动的段落。
        let current = content.peek().clone();
        let (body, signature) = crate::html::split_signature(&current);
        let html = crate::html::signed_body(
            &merge_formatting(
                body,
                crate::html::without_generated_signature(&rev.draft.body, signature),
            ),
            signature,
        );
        write_editor_html(&html);
        content.set(html);
        back_translation.set(rev.draft.back_translation);
        basis.set(Some(new_basis));
    };

    let mut set_added = move |index: usize, state: Added| {
        let mut list = added.write();
        list.retain(|(i, _)| *i != index);
        list.push((index, state));
    };
    // Outlook 和 Google 账号直接写入账号日历；应用专用密码账号、没有写入权限或 `as_file` 时改用 `.ics` 文件。
    let add_to_calendar = use_callback(
        move |(index, event, as_file): (usize, mail_sync::calendar::NewEvent, bool)| {
            let Some((account, dir)) = direct.clone().filter(|_| !as_file) else {
                set_added(index, open_ics(&event, ""));
                return;
            };
            set_added(index, Added::Working);
            spawn(async move {
                let (tx, rx) = oneshot::channel();
                let to_send = event.clone();
                std::thread::spawn(move || {
                    let credentials =
                        mail_sync::credentials::KeyringStore::for_desktop_account(managed);
                    let result = account
                        .connection(credentials, mail_sync::account::LoginMode::Interactive)
                        .and_then(|mut c| c.add_event(&dir, &to_send));
                    let _ = tx.send(result);
                });
                let state = match rx.await {
                    Ok(Ok(Some(_))) => Added::Saved(t!(
                        "已加入 {calendar_name} 日历。",
                        "Added to the {calendar_name} calendar."
                    )),
                    Ok(Ok(None)) => open_ics(&event, ""),
                    // 没有写入权限（较早连接的账号）：改用日历文件，并提示重新连接。
                    Ok(Err(mail_sync::SyncError::Auth(e))) => {
                        open_ics(&event, &format!("{e}{}", tr("。", ". ")))
                    }
                    Ok(Err(e)) => Added::Failed(t!(
                        "加入日历失败：{e}",
                        "Could not add to the calendar: {e}"
                    )),
                    Err(_) => Added::Failed(
                        tr(
                            "加入日历的后台任务意外结束",
                            "The calendar task stopped unexpectedly",
                        )
                        .into(),
                    ),
                };
                set_added(index, state);
            });
        },
    );

    let mut set_auto = move |on: bool| {
        auto.set(Some(on));
        let mut stored = Settings::load();
        stored
            .auto_analyze
            .insert(settings.read().connection_key(), on);
        if let Err(e) = stored.save() {
            error.set(Some(t!("无法保存设置：{e}", "Cannot save settings: {e}")));
        }
        if on && phase() == Phase::Idle {
            analyze();
        }
    };

    // 已开启自动分析时，打开邮件就开始分析。
    use_hook(move || {
        if auto() == Some(true) && !settings.read().autopilot {
            analyze();
        }
    });

    // 自动演示（--autopilot）：分析 → 每题选第一个选项 → 生成草稿 → 模拟手改（第一段加粗）
    // → 改选第一个问题 → 改写 → 采用，并把结果以 JSON 打印到标准输出，便于在无界面环境中检查。
    if props.settings.autopilot {
        use_future(move || async move {
            analyze();
            while phase() == Phase::Analyzing {
                pause(300).await;
            }
            let Some(a) = analysis.read().clone() else {
                return;
            };
            let first_choice = |q: &ai::Question, i: usize| {
                q.options.get(i).map(|o| Decision::Choice {
                    choice_id: o.id.clone(),
                })
            };
            let mut picks = Vec::new();
            for q in &a.questions {
                set_answer(&mut picks, &q.id, first_choice(q, 0));
            }
            answers.set(picks);
            generate();
            pause(500).await;
            while busy() {
                pause(300).await;
            }

            let js = format!(
                "const el = document.getElementById({id}); const p = el.querySelector('p');
                 if (p) {{ const r = document.createRange(); r.selectNodeContents(p);
                   const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
                   document.execCommand('bold'); }}
                 return el.innerHTML;",
                id = js_string(EDITOR_ID)
            );
            if let Ok(serde_json::Value::String(raw)) = read_dom(&js).await {
                content.set(clean_composer_html(&raw));
            }
            let before = content.read().clone();

            let Some(q) = a.questions.first() else {
                return;
            };
            set_answer(&mut answers.write(), &q.id, first_choice(q, 1));
            generate();
            pause(500).await;
            while busy() {
                pause(300).await;
            }
            let revision = pending
                .read()
                .as_ref()
                .map(|(r, _)| ai::render_marked(&r.changes));
            accept();
            let report = serde_json::json!({
                "questions": a.questions.len(),
                "draft_html_before": before,
                "revision": revision,
                "final_html": content.read().clone(),
                "error": error.read().clone(),
            });
            println!("AUTOPILOT {report}");
        });
    }

    let subscription_notice = props.settings.uses_subscription();
    let cloud = props.settings.is_cloud();
    // 订阅套餐登录的云端连接默认建议不开启。
    let recommend_on = !(cloud && subscription_notice);
    let has_draft = basis.read().is_some();

    rsx! {
        div { class: "ai-panel",
            div { class: "ai-head",
                crate::icons::Glyph { icon: crate::icons::Icon::Sparkle }
                span { class: "ai-title", {tr("回复建议", "Reply assistant")} }
                button { class: "ai-conn", r#type: "button",
                    title: if subscription_notice { t!("该连接按订阅套餐登录处理，使用受服务商条款约束；{APP_NAME} 不读取任何登录凭据。点击更换 AI。", "This connection signs in with a subscription plan and is subject to the provider's terms; {APP_NAME} never reads your sign-in credentials. Click to change the AI.") } else { tr("点击更换 AI", "Click to change the AI").to_owned() },
                    onclick: move |_| props.on_settings.call(()),
                    "{props.settings.conn.label()}" }
                span { class: "spacer" }
                button {
                    class: if auto().is_some() && analysis.read().is_none() && phase() != Phase::Analyzing { "primary" } else { "ghost" },
                    disabled: phase() == Phase::Analyzing,
                    onclick: move |_| analyze(),
                    if phase() == Phase::Analyzing { {tr("正在分析…", "Analyzing…")} } else if analysis.read().is_some() { {tr("重新分析", "Analyze again")} } else { {tr("分析这封邮件", "Analyze")} }
                }
            }
            if auto().is_none() && !props.settings.autopilot {
                div { class: "consent",
                    div { class: "ai-title", {tr("要自动分析新来信吗？", "Analyze new mail automatically?")} }
                    div { class: "ai-note",
                        if cloud {
                            {t!("开启后，打开邮件时会自动把来信内容发给 {}（云端服务）分析，准备回复选项。", "When on, opening a message automatically sends its content to {} (a cloud service) to prepare reply options.", props.settings.conn.label())}
                        } else {
                            {tr("开启后，打开邮件时会自动用本机模型分析来信，内容不离开这台电脑。", "When on, opening a message analyzes it with a local model. Nothing leaves this computer.")}
                        }
                        if subscription_notice {
                            {t!(" 这个连接按订阅套餐登录，使用受服务商条款约束：自动分析每封来信可能超出“个人正常使用”的范围，建议先不开启，需要时手动分析。{APP_NAME} 不读取任何登录凭据。", " This connection signs in with a subscription plan and is subject to the provider's terms: analyzing every message automatically may go beyond \"normal individual use\". We suggest leaving this off and analyzing by hand when needed. {APP_NAME} never reads your sign-in credentials.")}
                        }
                    }
                    div { class: "ai-actions",
                        button {
                            class: if recommend_on { "primary" } else { "ghost" },
                            onclick: move |_| set_auto(true),
                            {tr("开启自动分析", "Turn on")}
                        }
                        button {
                            class: if recommend_on { "ghost" } else { "primary" },
                            onclick: move |_| set_auto(false),
                            {tr("暂不开启", "Not now")}
                        }
                        span { class: "ai-note", {tr("之后可以随时在这里更改。", "You can change this here at any time.")} }
                    }
                }
            }
            if let Some(on) = auto() {
                div { class: "ai-foot",
                    if phase() == Phase::Idle && analysis.read().is_none() {
                        span { class: "ai-note", {tr("找出来信中需要你决定的问题，按你的选择起草回信。", "Finds the questions in a message that need your decision, then drafts a reply from your choices.")} }
                    }
                    span { class: "spacer" }
                    label { class: "ai-note",
                        input {
                            r#type: "checkbox",
                            checked: on,
                            onchange: move |e| set_auto(e.checked()),
                        }
                        {tr("自动分析", "Analyze automatically")}
                    }
                }
            }
            match phase() {
                Phase::Idle => rsx! {},
                Phase::Analyzing => rsx! { div { class: "ai-note", role: "status", {tr("正在阅读来信，整理需要你决定的问题…", "Reading the message and finding what needs your decision…")} } },
                Phase::Failed(e) => rsx! { div { class: "ai-error", {t!("分析失败：{e}", "Analysis failed: {e}")} } },
                Phase::Ready => rsx! {},
            }
            if let Some(a) = analysis.read().clone() {
                div { class: "ai-summary", "{a.summary}" }
                if !a.needs_reply {
                    div { class: "ai-note", {t!("判断：不需要回复（{}）", "No reply needed ({})", a.reason)} }
                }
                {
                    let tz = jiff::tz::TimeZone::system();
                    let today = jiff::Zoned::now().date();
                    let email_now = email.read().clone();
                    rsx! {
                        for (i, p) in a.events.iter().enumerate() {
                            if let Some(planned) = crate::event::plan(p, &email_now, &tz, today) {
                                {
                                    let status = added.read().iter().find(|(j, _)| *j == i).map(|(_, r)| r.clone());
                                    let event = planned.event.clone();
                                    let file_event = planned.event.clone();
                                    let working = status == Some(Added::Working);
                                    let saved = matches!(status, Some(Added::Saved(_)));
                                    rsx! {
                                        div { class: "event", key: "event-{i}",
                                            div { class: "event-head",
                                                crate::icons::Glyph { icon: crate::icons::Icon::Calendar }
                                                span { class: "ask", "{p.title}" }
                                            }
                                            div { class: "event-when", "{planned.when}" }
                                            if let Some(source) = planned.source_time.clone() {
                                                div { class: "ai-note", "{source}" }
                                            }
                                            if !p.location.is_empty() {
                                                div { class: "ai-note", {t!("地点：{}", "Location: {}", p.location)} }
                                            }
                                            if let Some(quote) = p.quote.clone() {
                                                div { class: "quote", "“{quote}”" }
                                            }
                                            div { class: "event-actions",
                                                if has_direct {
                                                    button {
                                                        class: "ghost",
                                                        r#type: "button",
                                                        disabled: working,
                                                        title: tr("生成日程文件（.ics），用系统默认的日历应用打开", "Create an event file (.ics) and open it in your default calendar app"),
                                                        onclick: move |_| add_to_calendar.call((i, file_event.clone(), true)),
                                                        {tr("导出 .ics", "Export .ics")}
                                                    }
                                                }
                                                button {
                                                    class: if saved { "ghost" } else { "primary" },
                                                    r#type: "button",
                                                    disabled: working || saved,
                                                    title: match &direct_address {
                                                        Some(a) => t!("加入 {a} 的 {calendar_name} 日历", "Add to the {calendar_name} calendar of {a}"),
                                                        None => tr("生成日程文件（.ics），用系统默认的日历应用打开", "Create an event file (.ics) and open it in your default calendar app").to_string(),
                                                    },
                                                    onclick: move |_| add_to_calendar.call((i, event.clone(), false)),
                                                    if working { {tr("正在加入…", "Adding…")} } else if saved { {tr("已加入", "Added")} } else if matches!(status, Some(Added::Opened(_))) { {tr("再次加入", "Add again")} } else { {tr("加入日历", "Add to calendar")} }
                                                }
                                            }
                                            match status {
                                                Some(Added::Saved(msg) | Added::Opened(msg)) => rsx! { div { class: "ai-note", role: "status", "{msg}" } },
                                                Some(Added::Failed(e)) => rsx! { div { class: "ai-error", "{e}" } },
                                                Some(Added::Working) | None => rsx! {},
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                for q in a.questions.clone() {
                    {
                        let current = answers.read().iter().find(|x| x.question_id == q.id).map(|x| x.decision.clone());
                        let custom_text = match &current { Some(Decision::Custom { text }) => text.clone(), _ => String::new() };
                        let qid_later = q.id.clone();
                        let qid_custom = q.id.clone();
                        let is_later = current == Some(Decision::Later);
                        rsx! {
                            div { class: "question", key: "{q.id}",
                                div { class: "ask", "{q.ask}" }
                                if let Some(quote) = q.quote.clone() {
                                    div { class: "quote", "“{quote}”" }
                                }
                                div { class: "chips",
                                    for o in q.options.clone() {
                                        {
                                            let selected = current == Some(Decision::Choice { choice_id: o.id.clone() });
                                            let qid = q.id.clone();
                                            let oid = o.id.clone();
                                            rsx! {
                                                button {
                                                    key: "{o.id}",
                                                    class: if selected { "chip selected" } else { "chip" },
                                                    onclick: move |_| {
                                                        let d = if selected { None } else { Some(Decision::Choice { choice_id: oid.clone() }) };
                                                        set_answer(&mut answers.write(), &qid, d);
                                                    },
                                                    "{o.label}"
                                                }
                                            }
                                        }
                                    }
                                    button {
                                        class: if is_later { "chip selected" } else { "chip" },
                                        onclick: move |_| {
                                            let d = if is_later { None } else { Some(Decision::Later) };
                                            set_answer(&mut answers.write(), &qid_later, d);
                                        },
                                        {tr("稍后答复", "Answer later")}
                                    }
                                }
                                input {
                                    class: "custom",
                                    placeholder: tr("或者直接写你的意思（可用中文）", "Or just write what you mean (any language)"),
                                    value: "{custom_text}",
                                    oninput: move |e| {
                                        let text = e.value();
                                        let d = if text.trim().is_empty() { None } else { Some(Decision::Custom { text }) };
                                        set_answer(&mut answers.write(), &qid_custom, d);
                                    },
                                }
                            }
                        }
                    }
                }
                div { class: "ai-actions",
                    input {
                        class: "custom",
                        placeholder: tr("补充说明（可用中文）", "Extra notes (any language)"),
                        value: "{note}",
                        oninput: move |e| note.set(e.value()),
                    }
                    select {
                        onchange: move |e| tone.set(match e.value().as_str() {
                            "formal" => Some(Tone::Formal),
                            "friendly" => Some(Tone::Friendly),
                            "brief" => Some(Tone::Brief),
                            _ => None,
                        }),
                        option { value: "", {tr("语气：跟随来信", "Tone: match the message")} }
                        option { value: "formal", {tr("正式", "Formal")} }
                        option { value: "friendly", {tr("友好", "Friendly")} }
                        option { value: "brief", {tr("简短", "Brief")} }
                    }
                    button {
                        class: "primary",
                        disabled: busy(),
                        onclick: move |_| generate(),
                        if busy() { {tr("生成中…", "Writing…")} } else if has_draft { {tr("按新选择改写", "Rewrite with new choices")} } else { {tr("生成草稿", "Write draft")} }
                    }
                }
            }
            if let Some(e) = error.read().clone() {
                div { class: "ai-error", "{e}" }
            }
            if let Some((rev, _)) = pending.read().clone() {
                div { class: "revision",
                    div { class: "ai-title", {tr("修改对比", "Changes")} }
                    div { class: "diff",
                        for (i, span) in rev.changes.iter().enumerate() {
                            match span {
                                DiffSpan::Same(s) => rsx! { span { key: "{i}", "{s}" } },
                                DiffSpan::Removed(s) => rsx! { del { key: "{i}", "{s}" } },
                                DiffSpan::Added(s) => rsx! { ins { key: "{i}", "{s}" } },
                            }
                        }
                    }
                    div { class: "ai-actions",
                        button { class: "primary", onclick: move |_| accept(), {tr("采用", "Accept")} }
                        button { class: "ghost", onclick: move |_| pending.set(None), {tr("放弃", "Discard")} }
                    }
                }
            }
            if let Some(back) = back_translation.read().clone() {
                details { class: "plain",
                    summary { {tr("回译（核对草稿意思）", "Back-translation (check the draft's meaning)")} }
                    pre { "{back}" }
                }
            }
        }
    }
}

async fn pause(ms: u32) {
    let _ = document::eval(&format!(
        "await new Promise(r => setTimeout(r, {ms})); return 0;"
    ))
    .await;
}
