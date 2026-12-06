//! 邮件操作：邮件信头里“回复”“转发”左边的 AI 按钮。
//!
//! “回复”“转发”是固定的系统操作；其余按钮在“设置 › 邮件操作”中配置：显示哪些、按什么顺序、叫什么名字，
//! 还可以添加自己写说明的操作。默认有三个：
//! - “AI 分析”：找出需要决定的问题和日程，按选择起草回信（见 [`crate::ai_panel`]）；
//! - “翻译”：把来信译成界面语言（见 [`crate::translate`]）；
//! - “生成日程”：从来信中提取时间、地点等信息，生成可加入日历的日程（见 [`crate::event`]）。
//!
//! 自定义操作把用户写的说明和来信一起交给 AI，结果是一段文字。
//! “生成日程”和自定义操作的结果显示在当前邮件下面，按邮件保存在全局，切换邮件再回来仍在。
//!
//! 设置文件中没有记录时使用默认操作；内置操作不能删除，只能隐藏，
//! 以后新增的内置操作会自动加到已保存清单的末尾。

use crate::ai_panel::{AiSettings, EventCards};
use crate::collection::MessageKey;
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use crate::settings::Settings;
use ai::EventProposal;
use dioxus::prelude::*;
use futures_channel::oneshot;
use mail_core::Email;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 操作的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// AI 分析：问题、选项和回信草稿。
    Analyze,
    /// 翻译全文。
    Translate,
    /// 提取信息，生成日程。
    Event,
    /// 用户自己写说明的操作。
    Custom,
}

impl ActionKind {
    /// 内置操作，按默认顺序排列。
    pub const BUILT_IN: [ActionKind; 3] = [
        ActionKind::Analyze,
        ActionKind::Translate,
        ActionKind::Event,
    ];

    fn default_id(self) -> &'static str {
        match self {
            ActionKind::Analyze => "analyze",
            ActionKind::Translate => "translate",
            ActionKind::Event => "event",
            ActionKind::Custom => "custom",
        }
    }

    /// 没有改名时显示的名称。
    pub fn default_name(self) -> &'static str {
        match self {
            ActionKind::Analyze => tr("AI 分析", "Analyze"),
            ActionKind::Translate => tr("翻译", "Translate"),
            ActionKind::Event => tr("生成日程", "Make event"),
            ActionKind::Custom => tr("自定义操作", "Custom action"),
        }
    }

    /// 设置中对这种操作的说明。
    pub fn description(self) -> &'static str {
        match self {
            ActionKind::Analyze => tr(
                "找出需要你决定的问题和日程，按你的选择起草回信。只用于收到的邮件。",
                "Finds what needs your decision and any dates, then drafts a reply from your choices. Only for messages you received.",
            ),
            ActionKind::Translate => tr(
                "用 AI 把邮件译成界面语言，保留原来的排版。",
                "Translates the message into the interface language with AI, keeping its layout.",
            ),
            ActionKind::Event => tr(
                "从邮件中提取时间、地点等信息，生成日程，确认后加入日历。",
                "Extracts the time, place and other details from the message and makes events you can add to your calendar.",
            ),
            ActionKind::Custom => tr(
                "把下面的说明和邮件一起交给 AI，结果显示在邮件下面。",
                "Sends the instruction below to the AI together with the message and shows the result under the message.",
            ),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            ActionKind::Analyze | ActionKind::Custom => Icon::Sparkle,
            ActionKind::Translate => Icon::Translate,
            ActionKind::Event => Icon::Calendar,
        }
    }
}

/// 一个邮件操作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAction {
    /// 清单中唯一的标识；内置操作用种类名，自定义操作用随机标识。
    pub id: String,
    pub kind: ActionKind,
    /// 用户起的名字；为空时用默认名称。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 自定义操作交给 AI 的说明。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// 不在邮件信头显示。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

impl MessageAction {
    pub fn built_in(kind: ActionKind) -> Self {
        Self {
            id: kind.default_id().into(),
            kind,
            name: String::new(),
            prompt: String::new(),
            hidden: false,
        }
    }

    /// 新的自定义操作（还没有名字和说明）。
    pub fn custom() -> Self {
        Self {
            id: format!("custom-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            kind: ActionKind::Custom,
            name: String::new(),
            prompt: String::new(),
            hidden: false,
        }
    }

    /// 显示的名称。
    pub fn label(&self) -> String {
        match self.name.trim() {
            "" => self.kind.default_name().to_owned(),
            name => name.to_owned(),
        }
    }

    /// 是否显示在邮件信头：没有隐藏，自定义操作还要写了说明。
    pub fn shown(&self) -> bool {
        !self.hidden && (self.kind != ActionKind::Custom || !self.prompt.trim().is_empty())
    }
}

/// 默认的操作清单。
pub fn defaults() -> Vec<MessageAction> {
    ActionKind::BUILT_IN
        .into_iter()
        .map(MessageAction::built_in)
        .collect()
}

/// 整理保存的清单：去掉重复的标识和重复的内置操作，补上缺少的内置操作。
pub fn normalize(list: Vec<MessageAction>) -> Vec<MessageAction> {
    let mut out: Vec<MessageAction> = Vec::with_capacity(list.len() + 3);
    for action in list {
        let duplicate = out.iter().any(|a| {
            a.id == action.id || (action.kind != ActionKind::Custom && a.kind == action.kind)
        });
        if !duplicate && !action.id.trim().is_empty() {
            out.push(action);
        }
    }
    for kind in ActionKind::BUILT_IN {
        if !out.iter().any(|a| a.kind == kind) {
            let mut action = MessageAction::built_in(kind);
            // 标识被自定义操作占用时换一个。
            while out.iter().any(|a| a.id == action.id) {
                action.id.push('_');
            }
            out.push(action);
        }
    }
    out
}

/// 当前的操作清单；启动时从设置读取，在“设置 › 邮件操作”中更改。
static ACTIONS: GlobalSignal<Vec<MessageAction>> =
    Signal::global(|| normalize(Settings::load().message_actions.unwrap_or_else(defaults)));

/// 当前的操作清单（在组件中读取时，更改后会重新渲染）。
pub fn current() -> Vec<MessageAction> {
    ACTIONS()
}

/// 设置中更改：立即生效并保存。与默认清单相同时不写入设置文件。
pub fn save(list: Vec<MessageAction>) -> std::io::Result<()> {
    let list = normalize(list);
    *ACTIONS.write() = list.clone();
    let mut settings = Settings::load();
    settings.message_actions = (list != defaults()).then_some(list);
    settings.save()
}

/// 一次操作的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Working,
    Events(Vec<EventProposal>),
    Text(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// 结果按界面语言写；换了语言后不再显示。
    lang: crate::lang::Lang,
    job: u64,
    outcome: Outcome,
}

static RESULTS: GlobalSignal<HashMap<(MessageKey, String), Entry>> = Signal::global(HashMap::new);
static JOBS: GlobalSignal<u64> = Signal::global(|| 0);

/// 这封邮件上某个操作的结果（订阅变化）；没有运行过或界面换了语言时为空。
pub fn outcome(key: &MessageKey, action_id: &str) -> Option<Outcome> {
    let lang = crate::lang::current();
    RESULTS
        .read()
        .get(&(key.clone(), action_id.to_owned()))
        .filter(|e| e.lang == lang)
        .map(|e| e.outcome.clone())
}

/// 收起这封邮件上某个操作的结果。
pub fn dismiss(key: &MessageKey, action_id: &str) {
    RESULTS.write().remove(&(key.clone(), action_id.to_owned()));
}

/// 在后台运行“生成日程”或自定义操作。结果写回全局，不随某个界面组件结束。
/// 分析和翻译有各自的入口（[`crate::ai_panel::start_analysis`]、[`crate::translate::start`]）。
pub fn start(key: MessageKey, email: Email, action: MessageAction, settings: AiSettings) {
    if !matches!(action.kind, ActionKind::Event | ActionKind::Custom) {
        return;
    }
    let job = {
        let mut jobs = JOBS.write();
        *jobs += 1;
        *jobs
    };
    let slot = (key, action.id.clone());
    RESULTS.write().insert(
        slot.clone(),
        Entry {
            lang: crate::lang::current(),
            job,
            outcome: Outcome::Working,
        },
    );
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let result = settings.assistant().and_then(|a| match action.kind {
            ActionKind::Event => a.extract_events(&email).map(Outcome::Events),
            _ => a.run_instruction(&email, &action.prompt).map(Outcome::Text),
        });
        let _ = tx.send(result.unwrap_or_else(|e| Outcome::Failed(e.to_string())));
    });
    dioxus::core::spawn_forever(async move {
        let outcome = rx.await.unwrap_or_else(|_| {
            Outcome::Failed(
                tr(
                    "后台任务意外结束",
                    "The background task stopped unexpectedly",
                )
                .into(),
            )
        });
        if let Some(entry) = RESULTS.write().get_mut(&slot).filter(|e| e.job == job) {
            entry.outcome = outcome;
        }
    });
}

#[derive(Props, Clone, PartialEq)]
pub struct ActionResultsProps {
    pub message: MessageKey,
    pub email: Email,
    pub settings: AiSettings,
    /// 这封邮件所在的账号和邮箱目录：Outlook 和 Google 登录的 Gmail 账号可把日程直接加入账号日历。
    #[props(default)]
    pub account: Option<mail_sync::account::AccountConfig>,
    #[props(default)]
    pub mailbox_dir: Option<std::path::PathBuf>,
    #[props(default)]
    pub managed: bool,
    /// 可以直接写入的各邮箱日历，供“加入日历”选择。
    #[props(default)]
    pub calendars: Vec<crate::calendar::Calendar>,
    #[props(default)]
    pub labels: Vec<crate::accounts::Mark>,
}

/// 当前邮件下面的“生成日程”和自定义操作结果，按操作清单的顺序排列。
#[component]
pub fn ActionResults(props: ActionResultsProps) -> Element {
    let actions = current();
    let shown: Vec<(MessageAction, Outcome)> = actions
        .into_iter()
        .filter(|a| matches!(a.kind, ActionKind::Event | ActionKind::Custom))
        .filter_map(|a| outcome(&props.message, &a.id).map(|o| (a, o)))
        .collect();
    rsx! {
        for (action, outcome) in shown {
            {
                let id = action.id.clone();
                let label = action.label();
                let rerun_key = props.message.clone();
                let rerun_email = props.email.clone();
                let rerun_action = action.clone();
                let rerun_settings = props.settings.clone();
                let close_key = props.message.clone();
                let close_id = action.id.clone();
                let working = outcome == Outcome::Working;
                rsx! {
                    div { class: "ai-panel action-result", key: "{id}",
                        onclick: move |event| event.stop_propagation(),
                        div { class: "ai-head",
                            Glyph { icon: action.kind.icon() }
                            span { class: "ai-title", "{label}" }
                            span { class: "spacer" }
                            button { class: "ghost small", r#type: "button", disabled: working,
                                onclick: move |_| start(rerun_key.clone(), rerun_email.clone(), rerun_action.clone(), rerun_settings.clone()),
                                if working { {tr("正在处理…", "Working…")} } else { {tr("重新运行", "Run again")} }
                            }
                            button { class: "ghost small icon-only", r#type: "button",
                                title: tr("收起", "Dismiss"), aria_label: t!("收起 {}", "Dismiss {}", label),
                                onclick: move |_| dismiss(&close_key, &close_id),
                                Glyph { icon: Icon::Close }
                            }
                        }
                        match outcome {
                            Outcome::Working => rsx! {
                                div { class: "ai-note", role: "status",
                                    if action.kind == ActionKind::Event {
                                        {tr("正在从邮件中找出时间、地点等信息…", "Finding the time, place and other details in the message…")}
                                    } else {
                                        {tr("正在按你的说明处理这封邮件…", "Working on the message with your instruction…")}
                                    }
                                }
                            },
                            Outcome::Failed(e) => rsx! { div { class: "ai-error", role: "alert", {t!("操作失败：{e}", "The action failed: {e}")} } },
                            Outcome::Events(events) if events.is_empty() => rsx! {
                                div { class: "ai-note", role: "status", {tr("这封邮件中没有找到可以加入日历的日程。", "No dates to add to your calendar were found in this message.")} }
                            },
                            Outcome::Events(events) => rsx! {
                                EventCards {
                                    events, email: props.email.clone(),
                                    account: props.account.clone(), mailbox_dir: props.mailbox_dir.clone(), managed: props.managed,
                                    calendars: props.calendars.clone(), labels: props.labels.clone(),
                                }
                                div { class: "ai-note", {tr("日程由 AI 提取，加入日历前请核对时间。", "Events are extracted by AI; check the times before adding them.")} }
                            },
                            Outcome::Text(text) => rsx! {
                                div { class: "action-text", "{text}" }
                                div { class: "ai-note", {tr("由 AI 生成，可能有误。", "Written by AI; it may contain mistakes.")} }
                            },
                        }
                    }
                }
            }
        }
    }
}

/// “设置 › 邮件操作”：显示哪些操作、顺序、名称，以及自定义操作。更改后立即生效并保存。
#[component]
pub fn ActionsPanel() -> Element {
    let mut error = use_signal(|| None::<String>);
    let list = current();
    let count = list.len();
    let mut update = move |change: &dyn Fn(&mut Vec<MessageAction>)| {
        let mut next = current();
        change(&mut next);
        error.set(save(next).err().map(|e| e.to_string()));
    };
    rsx! {
        p { class: "ai-note",
            {tr(
                "“回复”和“转发”始终显示。下面的操作显示在它们左边，可以隐藏、改名、调整顺序，也可以添加自己写说明的 AI 操作。",
                "Reply and Forward are always shown. The actions below appear to their left: hide, rename or reorder them, or add AI actions with your own instructions.",
            )}
        }
        ul { class: "action-list",
            for (index, action) in list.into_iter().enumerate() {
                {
                    let id = action.id.clone();
                    let custom = action.kind == ActionKind::Custom;
                    let missing_prompt = custom && action.prompt.trim().is_empty();
                    let (id_hide, id_name, id_prompt, id_delete) = (id.clone(), id.clone(), id.clone(), id.clone());
                    rsx! {
                        li { class: "action-item", key: "{id}",
                            div { class: "action-row",
                                label { class: "settings-check",
                                    input {
                                        r#type: "checkbox",
                                        checked: !action.hidden,
                                        aria_label: t!("显示 {}", "Show {}", action.label()),
                                        onchange: move |e| {
                                            let on = e.checked();
                                            update(&|l| if let Some(a) = l.iter_mut().find(|a| a.id == id_hide) { a.hidden = !on });
                                        },
                                    }
                                    Glyph { icon: action.kind.icon() }
                                    span { "{action.label()}" }
                                }
                                span { class: "spacer" }
                                button { class: "ghost small", r#type: "button", disabled: index == 0,
                                    title: tr("上移", "Move up"), aria_label: t!("上移 {}", "Move {} up", action.label()),
                                    onclick: move |_| update(&|l| if index > 0 && index < l.len() { l.swap(index - 1, index) }),
                                    "↑"
                                }
                                button { class: "ghost small", r#type: "button", disabled: index + 1 >= count,
                                    title: tr("下移", "Move down"), aria_label: t!("下移 {}", "Move {} down", action.label()),
                                    onclick: move |_| update(&|l| if index + 1 < l.len() { l.swap(index, index + 1) }),
                                    "↓"
                                }
                                if custom {
                                    button { class: "ghost small danger", r#type: "button",
                                        aria_label: t!("删除 {}", "Delete {}", action.label()),
                                        onclick: move |_| update(&|l| l.retain(|a| a.id != id_delete)),
                                        {tr("删除", "Delete")}
                                    }
                                }
                            }
                            p { class: "ai-note", "{action.kind.description()}" }
                            label {
                                {tr("名称", "Name")}
                                input {
                                    r#type: "text",
                                    value: "{action.name}",
                                    placeholder: action.kind.default_name(),
                                    maxlength: 40,
                                    oninput: move |e| {
                                        let name = e.value();
                                        update(&|l| if let Some(a) = l.iter_mut().find(|a| a.id == id_name) { a.name = name.clone() });
                                    },
                                }
                            }
                            if custom {
                                label {
                                    {tr("给 AI 的说明", "Instruction for the AI")}
                                    textarea {
                                        rows: 3,
                                        value: "{action.prompt}",
                                        placeholder: tr("例如：列出邮件中所有的金额和截止日期。", "For example: List every amount and deadline in the message."),
                                        oninput: move |e| {
                                            let prompt = e.value();
                                            update(&|l| if let Some(a) = l.iter_mut().find(|a| a.id == id_prompt) { a.prompt = prompt.clone() });
                                        },
                                    }
                                }
                                if missing_prompt {
                                    p { class: "ai-note", {tr("写好说明后才会显示在邮件信头。", "It appears on messages once it has an instruction.")} }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "ai-actions",
            button { class: "ghost", r#type: "button",
                onclick: move |_| update(&|l| l.push(MessageAction::custom())),
                Glyph { icon: Icon::Plus }
                {tr("添加操作", "Add action")}
            }
            button { class: "ghost", r#type: "button",
                onclick: move |_| update(&|l| *l = defaults()),
                {tr("恢复默认", "Restore defaults")}
            }
        }
        p { class: "ai-note",
            {tr(
                "AI 操作使用“AI 设置”中选择的连接，邮件内容会交给该连接处理。",
                "AI actions use the connection chosen under AI, which receives the message content.",
            )}
        }
        if let Some(e) = error() {
            p { class: "send-status error", role: "alert", {tr("设置已更改，但未能保存：", "Setting changed, but could not be saved: ")} "{e}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_analyze_translate_and_event() {
        let kinds: Vec<_> = defaults().iter().map(|a| a.kind).collect();
        assert_eq!(
            kinds,
            [
                ActionKind::Analyze,
                ActionKind::Translate,
                ActionKind::Event
            ]
        );
        assert!(defaults().iter().all(MessageAction::shown));
    }

    #[test]
    fn normalize_dedupes_and_restores_built_ins() {
        let mut custom = MessageAction::custom();
        custom.prompt = "Summarize".into();
        let mut translate = MessageAction::built_in(ActionKind::Translate);
        translate.hidden = true;
        let list = normalize(vec![
            custom.clone(),
            translate.clone(),
            MessageAction::built_in(ActionKind::Translate),
            custom.clone(),
        ]);
        // 保留用户的顺序和隐藏；缺少的内置操作补在末尾。
        assert_eq!(
            list.iter().map(|a| a.kind).collect::<Vec<_>>(),
            [
                ActionKind::Custom,
                ActionKind::Translate,
                ActionKind::Analyze,
                ActionKind::Event
            ]
        );
        assert!(list[1].hidden);
        // 自定义操作占用了内置标识时，补上的内置操作换一个标识。
        let mut squatter = MessageAction::custom();
        squatter.id = "event".into();
        let list = normalize(vec![squatter]);
        let ids: Vec<_> = list.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["event", "analyze", "translate", "event_"]);
    }

    #[test]
    fn labels_and_visibility() {
        let mut custom = MessageAction::custom();
        assert!(!custom.shown(), "没有说明的自定义操作不显示");
        custom.prompt = "  ".into();
        assert!(!custom.shown());
        custom.prompt = "List the deadlines".into();
        assert!(custom.shown());
        custom.name = "  Deadlines ".into();
        assert_eq!(custom.label(), "Deadlines");
        let mut event = MessageAction::built_in(ActionKind::Event);
        assert_eq!(event.label(), ActionKind::Event.default_name());
        event.hidden = true;
        assert!(!event.shown());
    }

    #[test]
    fn saved_list_round_trips() {
        let mut custom = MessageAction::custom();
        custom.name = "Deadlines".into();
        custom.prompt = "List the deadlines".into();
        let settings = Settings {
            message_actions: Some(vec![custom.clone()]),
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.message_actions, Some(vec![custom]));
        // 默认清单不写入设置文件。
        let text = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!text.contains("message_actions"));
    }
}
