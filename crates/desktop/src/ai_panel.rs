//! “AI 分析”：在邮件信头点“AI 分析”后，结果显示在这封邮件下面：摘要、需要决定的问题和日程。
//! 点选方向后生成草稿，这时才展开回信面板，草稿流式写进写信框；
//! 已有草稿时改选项，显示修改对比，由用户采用或放弃。
//! 来信提到日程时列出来，可一键交给系统日历应用（见 [`crate::event`]）。
//! 来信语言与界面语言不同时，提示翻译全文（见 [`crate::translate`]）。
//!
//! 模型调用是阻塞的，放在后台线程执行，结果经通道回到界面。
//! 分析结果按邮件保存在全局：切换到别的邮件再回来仍在，分析也不因界面重建而中断。

use crate::ai_settings::AiConnection;
use crate::collection::MessageKey;
use crate::composer::{EDITOR_ID, js_string, read_dom, write_editor_html};
use crate::lang::tr;
use crate::mail_html::{clean_composer_html, html_to_text, merge_formatting, text_to_html};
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
use std::collections::HashMap;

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

    pub(crate) fn assistant(&self) -> Result<Assistant<Box<dyn Backend>>, AiError> {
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

/// 一封邮件的分析状态。
#[derive(Debug, Clone, PartialEq)]
pub enum Analyzed {
    Working,
    Ready(Analysis),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// 摘要和问题按界面语言写；换了语言后不再显示。
    lang: crate::lang::Lang,
    job: u64,
    state: Analyzed,
}

static ANALYSES: GlobalSignal<HashMap<MessageKey, Entry>> = Signal::global(HashMap::new);
static JOBS: GlobalSignal<u64> = Signal::global(|| 0);

/// 这封邮件的分析状态（订阅变化）；没有分析过或界面换了语言时为空。
pub fn analysis_state(key: &MessageKey) -> Option<Analyzed> {
    let lang = crate::lang::current();
    ANALYSES
        .read()
        .get(key)
        .filter(|e| e.lang == lang)
        .map(|e| e.state.clone())
}

/// 开始分析一封邮件。结果写回全局，不随某个界面组件结束。
pub fn start_analysis(key: MessageKey, email: Email, settings: AiSettings) {
    let job = {
        let mut jobs = JOBS.write();
        *jobs += 1;
        *jobs
    };
    ANALYSES.write().insert(
        key.clone(),
        Entry {
            lang: crate::lang::current(),
            job,
            state: Analyzed::Working,
        },
    );
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let result = settings
            .assistant()
            .and_then(|a| a.analyze(&email))
            .map_err(|e| e.to_string());
        let _ = tx.send(result);
    });
    dioxus::core::spawn_forever(async move {
        let state = match rx.await {
            Ok(Ok(a)) => Analyzed::Ready(a),
            Ok(Err(e)) => Analyzed::Failed(e),
            Err(_) => Analyzed::Failed(
                tr(
                    "后台任务意外结束",
                    "The background task stopped unexpectedly",
                )
                .into(),
            ),
        };
        if let Some(entry) = ANALYSES.write().get_mut(&key).filter(|e| e.job == job) {
            entry.state = state;
        }
    });
}

/// 这个 AI 连接是否设为选中收到的邮件时自动分析（默认手动）。
pub fn auto_analyze(connection_key: &str) -> bool {
    Settings::load()
        .auto_analyze
        .get(connection_key)
        .copied()
        .unwrap_or(false)
}

/// 两个语言标识是否是同一种语言（只比较主标签，`zh-CN` 与 `zh` 相同）。
fn same_language(a: &str, b: &str) -> bool {
    let primary = |s: &str| {
        s.split(['-', '_'])
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    };
    primary(a) == primary(b)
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
    /// 分析的那封邮件（当前邮件）。
    pub message: MessageKey,
    pub email: Email,
    /// 是收到的邮件（不是自己发出的）：只有收到的邮件会自动分析。
    #[props(default)]
    pub received: bool,
    /// 生成草稿时展开回信面板。
    pub on_reply: EventHandler<()>,
    /// 把这封邮件译成界面语言。
    pub on_translate: EventHandler<()>,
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
    /// 可以直接写入的各邮箱日历，供“加入日历”选择；默认是这封邮件所在的邮箱。
    #[props(default)]
    pub calendars: Vec<crate::calendar::Calendar>,
    #[props(default)]
    pub labels: Vec<crate::accounts::Mark>,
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
    let message = use_signal(|| props.message.clone());
    let mut content = props.content;

    let state = use_memo(move || analysis_state(&message.read()));
    let phase = use_memo(move || match state() {
        None => Phase::Idle,
        Some(Analyzed::Working) => Phase::Analyzing,
        Some(Analyzed::Ready(_)) => Phase::Ready,
        Some(Analyzed::Failed(e)) => Phase::Failed(e),
    });
    let analysis = use_memo(move || match state() {
        Some(Analyzed::Ready(a)) => Some(a),
        _ => None,
    });
    // 不需要回复的邮件默认不显示起草部分，点“仍要起草回信”后显示。
    let mut draft_anyway = use_signal(|| false);
    let mut answers = use_signal(Vec::<Answer>::new);
    let mut note = use_signal(String::new);
    let mut tone = use_signal(|| None::<Tone>);
    let mut busy = props.busy;
    let mut error = use_signal(|| None::<String>);
    let mut basis = use_signal(|| None::<DraftBasis>);
    let mut back_translation = use_signal(|| None::<String>);
    let mut pending = use_signal(|| None::<(Revision, DraftBasis)>);
    let mut analyze = move || {
        error.set(None);
        start_analysis(
            message.peek().clone(),
            email.peek().clone(),
            settings.peek().clone(),
        );
    };
    // 新的分析结果：清掉按上一次结果做的选择。
    use_effect(move || {
        let _ = analysis.read();
        answers.set(Vec::new());
        basis.set(None);
        pending.set(None);
        draft_anyway.set(false);
    });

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
        // 有了草稿才展开回信面板。
        props.on_reply.call(());
        let current_html = content.peek().clone();
        let (body, signature) = crate::mail_html::split_signature(&current_html);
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
                    Msg::Body(body) => write_editor_html(&crate::mail_html::signed_body(
                        &text_to_html(crate::mail_html::without_generated_signature(
                            &body, &signature,
                        )),
                        &signature,
                    )),
                    Msg::Drafted(Ok((draft, new_basis))) => {
                        let html = crate::mail_html::signed_body(
                            &text_to_html(crate::mail_html::without_generated_signature(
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
        let (body, signature) = crate::mail_html::split_signature(&current);
        let html = crate::mail_html::signed_body(
            &merge_formatting(
                body,
                crate::mail_html::without_generated_signature(&rev.draft.body, signature),
            ),
            signature,
        );
        write_editor_html(&html);
        content.set(html);
        back_translation.set(rev.draft.back_translation);
        basis.set(Some(new_basis));
    };

    // 在“设置 › AI 设置”中开启了自动分析时，选中收到的邮件就开始分析（已有结果的不再分析）。
    let received = props.received;
    use_hook(move || {
        if received
            && state.peek().is_none()
            && !settings.peek().autopilot
            && auto_analyze(&settings.peek().connection_key())
        {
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
    let has_draft = basis.read().is_some();
    // 还没分析时不占地方：在信头点“AI 分析”后才显示。
    if phase() == Phase::Idle && !has_draft && pending.read().is_none() {
        return rsx! {};
    }
    let ui_lang = props
        .settings
        .ui_lang
        .clone()
        .unwrap_or_else(|| crate::lang::current().code().to_owned());
    let translation = crate::translate::get(&message.read());
    let offer_translation =
        analysis.read().as_ref().is_some_and(|a| {
            !a.language.trim().is_empty() && !same_language(&a.language, &ui_lang)
        }) && translation.is_none();
    let show_drafting = analysis
        .read()
        .as_ref()
        .is_some_and(|a| a.needs_reply || !a.questions.is_empty())
        || has_draft
        || draft_anyway();

    rsx! {
        div { class: "ai-panel",
            onclick: move |event| event.stop_propagation(),
            div { class: "ai-head",
                crate::icons::Glyph { icon: crate::icons::Icon::Sparkle }
                span { class: "ai-title", {tr("AI 分析", "AI analysis")} }
                button { class: "ai-conn", r#type: "button",
                    title: if subscription_notice { t!("该连接按订阅套餐登录处理，使用受服务商条款约束；{APP_NAME} 不读取任何登录凭据。点击更换 AI。", "This connection signs in with a subscription plan and is subject to the provider's terms; {APP_NAME} never reads your sign-in credentials. Click to change the AI.") } else { tr("点击更换 AI", "Click to change the AI").to_owned() },
                    onclick: move |_| props.on_settings.call(()),
                    "{props.settings.conn.label()}" }
                span { class: "spacer" }
                button {
                    class: "ghost",
                    disabled: phase() == Phase::Analyzing,
                    onclick: move |_| analyze(),
                    if phase() == Phase::Analyzing { {tr("正在分析…", "Analyzing…")} } else if analysis.read().is_some() || matches!(phase(), Phase::Failed(_)) { {tr("重新分析", "Analyze again")} } else { {tr("分析这封邮件", "Analyze")} }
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
                if offer_translation {
                    div { class: "ai-translate",
                        span { class: "ai-note", {t!("这封邮件是用{}写的。", "This message is written in {}.", crate::translate::language_name(&a.language))} }
                        button { class: "ghost small", r#type: "button",
                            onclick: move |_| props.on_translate.call(()),
                            crate::icons::Glyph { icon: crate::icons::Icon::Translate }
                            {tr("翻译全文", "Translate the message")} }
                    }
                }
                if !a.needs_reply {
                    div { class: "ai-note", {t!("判断：不需要回复（{}）", "No reply needed ({})", a.reason)} }
                    if !show_drafting {
                        div { class: "ai-actions",
                            button { class: "ghost small", r#type: "button", onclick: move |_| draft_anyway.set(true),
                                {tr("仍要起草回信", "Draft a reply anyway")} }
                        }
                    }
                }
                if !a.events.is_empty() {
                    EventCards {
                        events: a.events.clone(), email: email.read().clone(),
                        account: props.account.clone(), mailbox_dir: props.mailbox_dir.clone(), managed: props.managed,
                        calendars: props.calendars.clone(), labels: props.labels.clone(),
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
                if show_drafting {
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

#[derive(Props, Clone, PartialEq)]
pub struct EventCardsProps {
    /// AI 从来信中找出的日程。
    pub events: Vec<ai::EventProposal>,
    /// 日程所在的来信（用于换算相对日期和写日程说明）。
    pub email: Email,
    /// 来信所在的账号和邮箱目录：Outlook 和 Google 登录的 Gmail 账号可把日程直接加入账号日历。
    #[props(default)]
    pub account: Option<mail_sync::account::AccountConfig>,
    #[props(default)]
    pub mailbox_dir: Option<std::path::PathBuf>,
    #[props(default)]
    pub managed: bool,
    /// 可以直接写入的各邮箱日历；有两个及以上时可以选择加入哪一个。为空时只用来信所在的邮箱。
    #[props(default)]
    pub calendars: Vec<crate::calendar::Calendar>,
    #[props(default)]
    pub labels: Vec<crate::accounts::Mark>,
}

/// 上次选择加入的日历（邮箱地址, 日历标识），下次默认仍加入它。
static LAST_CALENDAR: GlobalSignal<Option<(String, Option<String>)>> = Signal::global(|| None);

/// 默认加入的日历：上次选择的，否则来信所在邮箱的第一个日历（主日历在前），否则第一个。
fn default_calendar(
    options: &[crate::calendar::Target],
    last: Option<(&str, Option<&str>)>,
    mail_account: Option<&str>,
) -> Option<usize> {
    let same = |t: &crate::calendar::Target, address: &str| {
        t.calendar.account.address().eq_ignore_ascii_case(address)
    };
    last.and_then(|(address, id)| {
        options
            .iter()
            .position(|t| same(t, address) && t.id.as_deref() == id)
    })
    .or_else(|| mail_account.and_then(|a| options.iter().position(|t| same(t, a))))
    .or((!options.is_empty()).then_some(0))
}

/// 一组日程卡片：换算后的时间、地点、原句，以及“加入日历”按钮。
/// “AI 分析”和“生成日程”共用。
#[component]
pub fn EventCards(props: EventCardsProps) -> Element {
    // 每项日程“加入日历”的状态：(序号, 状态)。换了一组日程时清空。
    let mut added = use_signal(Vec::<(usize, Added)>::new);
    let events = props.events.clone();
    use_effect(use_reactive!(|events| {
        let _ = events;
        added.set(Vec::new());
    }));
    // 能直接写入日历的账号；应用专用密码的 Gmail 账号只能导出 `.ics`。
    // 没有传入日历列表时，只看来信所在的邮箱。
    let accounts: Vec<crate::calendar::Calendar> = if props.calendars.is_empty() {
        match (&props.account, &props.mailbox_dir) {
            (
                Some(
                    a @ (mail_sync::account::AccountConfig::Outlook { .. }
                    | mail_sync::account::AccountConfig::Gmail {
                        google_oauth: true, ..
                    }),
                ),
                Some(dir),
            ) => vec![crate::calendar::Calendar {
                index: 0,
                account: a.clone(),
                dir: dir.clone(),
            }],
            _ => Vec::new(),
        }
    } else {
        props.calendars.clone()
    };
    // 各邮箱中可以写入、且选择同步的日历；设置中改了要同步的日历后重新读取。
    let options = use_memo(use_reactive!(|accounts| {
        let _ = crate::calendar::CHOICE_REVISION();
        crate::calendar::targets(&accounts)
    }))();
    let mail_address = props.account.as_ref().map(|a| a.address().to_owned());
    let last = LAST_CALENDAR.read().clone();
    let picked = default_calendar(
        &options,
        last.as_ref().map(|(a, id)| (a.as_str(), id.as_deref())),
        mail_address.as_deref(),
    );
    // 来信所在的邮箱不能直接写入日历，或可选的日历不止一个时，显示选择框。
    let show_picker = options.len() > 1
        || picked.is_some_and(|i| {
            mail_address.as_deref().is_none_or(|a| {
                !options[i]
                    .calendar
                    .account
                    .address()
                    .eq_ignore_ascii_case(a)
            })
        });
    let direct = picked.map(|i| options[i].clone());
    let calendar_name = direct.as_ref().map(|t| t.name.clone()).unwrap_or_default();
    let title_name = calendar_name.clone();
    let direct_address = direct
        .as_ref()
        .map(|t| t.calendar.account.address().to_owned());
    let has_direct = direct.is_some();
    let managed = props.managed;
    let mut set_added = move |index: usize, state: Added| {
        let mut list = added.write();
        list.retain(|(i, _)| *i != index);
        list.push((index, state));
    };
    // Outlook 和 Google 账号直接写入账号日历；应用专用密码账号、没有写入权限或 `as_file` 时改用 `.ics` 文件。
    let add_to_calendar = use_callback(
        move |(index, event, as_file): (usize, mail_sync::calendar::NewEvent, bool)| {
            let Some(target) = direct.clone().filter(|_| !as_file) else {
                set_added(index, open_ics(&event, ""));
                return;
            };
            set_added(index, Added::Working);
            let calendar_name = calendar_name.clone();
            spawn(async move {
                let (tx, rx) = oneshot::channel();
                let to_send = event.clone();
                std::thread::spawn(move || {
                    let credentials =
                        mail_sync::credentials::KeyringStore::for_desktop_account(managed);
                    let crate::calendar::Target { calendar, id, .. } = target;
                    let result = calendar
                        .account
                        .connection(credentials, mail_sync::account::LoginMode::Interactive)
                        .and_then(|mut c| c.add_event(&calendar.dir, id.as_deref(), &to_send));
                    let _ = tx.send(result);
                });
                let state = match rx.await {
                    Ok(Ok(Some(_))) => Added::Saved(t!(
                        "已加入“{calendar_name}”。",
                        "Added to “{calendar_name}”."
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

    let tz = jiff::tz::TimeZone::system();
    let today = jiff::Zoned::now().date();
    let email_now = props.email.clone();
    let pick_options = options.clone();
    rsx! {
        if show_picker {
            label { class: "event-calendar-pick",
                span { {tr("加入日历：", "Add to calendar:")} }
                crate::calendar_edit::CalendarPicker {
                    targets: options.clone(), labels: props.labels.clone(), selected: picked,
                    aria_label: tr("加入哪个日历", "Calendar to add to").to_string(),
                    disabled: added.read().iter().any(|(_, s)| *s == Added::Working),
                    on_pick: move |i: usize| {
                        if let Some(t) = pick_options.get(i) {
                            *LAST_CALENDAR.write() =
                                Some((t.calendar.account.address().to_owned(), t.id.clone()));
                            // 换了日历后可以再加入一次。
                            added.set(Vec::new());
                        }
                    },
                }
            }
        }
        for (i, p) in props.events.iter().enumerate() {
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
                                        Some(a) => t!("加入 {a} 的“{title_name}”", "Add to “{title_name}” of {a}"),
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

async fn pause(ms: u32) {
    let _ = document::eval(&format!(
        "await new Promise(r => setTimeout(r, {ms})); return 0;"
    ))
    .await;
}

#[cfg(test)]
mod calendar_choice_tests {
    use super::default_calendar;
    use crate::calendar::{Calendar, Target};
    use mail_sync::account::AccountConfig;

    fn target(index: usize, address: &str, id: Option<&str>) -> Target {
        Target {
            calendar: Calendar {
                index,
                account: AccountConfig::Outlook {
                    aliases: Vec::new(),
                    address: address.into(),
                    client_id: "id".into(),
                    base: None,
                    days: None,
                },
                dir: std::path::PathBuf::from(address),
            },
            id: id.map(String::from),
            name: id.unwrap_or("Calendar").into(),
        }
    }

    #[test]
    fn prefers_the_last_choice_then_the_mail_account_then_the_first() {
        let options = [
            target(0, "home@example.com", Some("main")),
            target(0, "home@example.com", Some("family")),
            target(2, "work@example.com", Some("main")),
            target(2, "work@example.com", Some("team")),
        ];
        assert_eq!(default_calendar(&options, None, None), Some(0));
        // 来信所在邮箱的第一个（主）日历。
        assert_eq!(
            default_calendar(&options, None, Some("WORK@example.com")),
            Some(2)
        );
        // 上次选的是某个邮箱下的某个日历。
        assert_eq!(
            default_calendar(
                &options,
                Some(("work@example.com", Some("team"))),
                Some("home@example.com")
            ),
            Some(3)
        );
        assert_eq!(
            default_calendar(
                &options,
                Some(("home@example.com", Some("family"))),
                Some("work@example.com")
            ),
            Some(1)
        );
        // 上次选择的日历已不同步或已断开连接：退回来信所在的邮箱。
        assert_eq!(
            default_calendar(
                &options,
                Some(("home@example.com", Some("gone"))),
                Some("work@example.com")
            ),
            Some(2)
        );
        assert_eq!(default_calendar(&[], None, None), None);
    }
}
