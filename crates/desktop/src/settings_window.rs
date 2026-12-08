//! “设置”窗口：左侧列出各个设置项（邮箱账号、AI 设置、邮件操作、快捷键、通用），右侧显示所选的一项。
//!
//! 打开设置时暂停后台同步。更改邮箱账号会重新载入邮箱界面，所以只有打开前写信框已保存、
//! 也没有进行中的同步或发送时，才能在“邮箱账号”中连接账号或更改名称、颜色。

use crate::account_panel::AccountPanel;
use crate::accounts::{Accounts, Profile};
use crate::ai_settings::AiSettingsPanel;
use crate::icons::{Glyph, Icon};
use crate::lang::{Lang, tr};
use crate::shortcuts::ShortcutsPanel;
use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsTab {
    Accounts,
    Ai,
    /// 邮件信头的 AI 操作（见 [`crate::actions`]）。
    Actions,
    Shortcuts,
    General,
}

impl SettingsTab {
    const ALL: [SettingsTab; 5] = [
        SettingsTab::Accounts,
        SettingsTab::Ai,
        SettingsTab::Actions,
        SettingsTab::Shortcuts,
        SettingsTab::General,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Accounts => tr("邮箱账号", "Mail accounts"),
            SettingsTab::Ai => tr("AI 设置", "AI"),
            SettingsTab::Actions => tr("邮件操作", "Message actions"),
            SettingsTab::Shortcuts => tr("快捷键", "Keyboard shortcuts"),
            SettingsTab::General => tr("通用", "General"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsTab::Accounts => Icon::Account,
            SettingsTab::Ai => Icon::Sparkle,
            SettingsTab::Actions => Icon::Bolt,
            SettingsTab::Shortcuts => Icon::Keyboard,
            SettingsTab::General => Icon::Settings,
        }
    }
}

/// 打开中的设置窗口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OpenSettings {
    pub tab: SettingsTab,
    /// 打开前写信框已保存，且没有进行中的同步、发送：可以更改邮箱账号。
    pub accounts: bool,
}

/// 上次查看的设置项；从左栏打开设置时回到这一项。
static LAST: GlobalSignal<SettingsTab> = Signal::global(|| SettingsTab::Accounts);

/// 打开设置窗口；`tab` 为空时打开上次查看的一项。
pub fn open(mut state: Signal<Option<OpenSettings>>, tab: Option<SettingsTab>, accounts: bool) {
    let tab = tab.unwrap_or_else(|| *LAST.peek());
    *LAST.write() = tab;
    state.set(Some(OpenSettings { tab, accounts }));
}

#[component]
pub fn SettingsWindow(
    state: Signal<Option<OpenSettings>>,
    /// 读取账号清单失败时的错误。
    load_error: Option<String>,
    accounts: Accounts,
    suggested: Option<Profile>,
    on_selected: EventHandler<Accounts>,
) -> Element {
    let busy = use_signal(|| false);
    let current = state();
    use_effect(use_reactive!(|current| {
        let _ = current;
        crate::platform::redraw();
    }));
    let Some(current) = current else {
        return rsx! {};
    };
    let mut close = move || {
        if !busy() {
            state.set(None);
        }
    };
    let body = match current.tab {
        SettingsTab::Accounts => match load_error {
            Some(e) => rsx! { p { class: "send-status error", role: "alert", "{e}" } },
            None if !current.accounts => rsx! {
                p { class: "ai-note",
                    {tr(
                        "打开设置时正在同步、发送或分析邮件，或者未能保存正在写的邮件，暂时不能更改邮箱账号。请关闭设置，稍后再打开。",
                        "Mail accounts can't be changed right now: settings were opened while mail was syncing, sending or being analyzed, or the message you were writing could not be saved. Close settings and open them again later.",
                    )}
                }
            },
            None => rsx! { AccountPanel { accounts, suggested, busy, on_selected } },
        },
        SettingsTab::Ai => rsx! { AiSettingsPanel { busy } },
        SettingsTab::Actions => rsx! { crate::actions::ActionsPanel {} },
        SettingsTab::Shortcuts => rsx! { ShortcutsPanel {} },
        SettingsTab::General => rsx! { GeneralPanel {} },
    };
    rsx! {
        div { class: if crate::platform::WEBVIEW { "account-backdrop" } else { "account-backdrop native-settings" },
            section { class: "settings-dialog", role: "dialog", "aria-modal": "true", "aria-labelledby": "settings-title",
                onkeydown: move |e| if e.key() == Key::Named(NamedKey::Escape) { close() },
                nav { class: "settings-nav", aria_label: tr("设置项", "Settings sections"),
                    h2 { id: "settings-title", {tr("设置", "Settings")} }
                    for tab in SettingsTab::ALL {
                        button { key: "{tab:?}",
                            class: if tab == current.tab { "settings-tab active" } else { "settings-tab" },
                            aria_current: (tab == current.tab).then_some("page"),
                            disabled: busy() && tab != current.tab,
                            onclick: move |_| open(state, Some(tab), current.accounts),
                            Glyph { icon: tab.icon() }
                            span { "{tab.label()}" }
                        }
                    }
                }
                div { class: "settings-body",
                    header {
                        h3 { "{current.tab.label()}" }
                        button { class: "ghost", autofocus: true, disabled: busy(), onclick: move |_| close(), {tr("关闭", "Close")} }
                    }
                    {body}
                }
            }
        }
    }
}

/// “通用”：界面语言、是否自动加载外部图片。更改后立即生效并保存。
#[component]
fn GeneralPanel() -> Element {
    let mut error = use_signal(|| None::<String>);
    let mut image_error = use_signal(|| None::<String>);
    let mut saved_language = use_signal(|| crate::settings::Settings::load().language());
    let current = crate::lang::current();
    crate::lang::subscribe();
    let mut change = move |value: String| {
        let lang = Lang::from_code(&value);
        match crate::lang::change(lang) {
            Ok(()) => {
                saved_language.set(lang);
                error.set(None);
            }
            Err(e) => error.set(Some(e.to_string())),
        }
    };
    let mut set_images = move |checked| {
        image_error.set(
            crate::settings::set_remote_images(checked)
                .err()
                .map(|e| e.to_string()),
        );
    };
    rsx! {
        fieldset {
            legend { {tr("语言", "Language")} }
            if crate::platform::WEBVIEW {
                label {
                    {tr("界面语言", "Display language")}
                    select {
                        onchange: move |e| change(e.value()),
                        for lang in Lang::ALL {
                            option { key: "{lang.code()}", value: lang.code(), selected: lang == current, "{lang.native_name()}" }
                        }
                    }
                }
            } else {
                div { class: "settings-option",
                    span { {tr("界面语言", "Display language")} }
                    crate::platform::NativeSelect {
                        label: tr("界面语言", "Display language"), selected: saved_language().code().to_owned(),
                        options: Lang::ALL.iter().map(|lang| (lang.code().to_owned(), lang.native_name().to_owned())).collect(),
                        on_select: change,
                    }
                    if saved_language() != current {
                        p { class: "ai-note", {tr("语言将在下次启动时切换。", "The language will change when you next start the app.")} }
                    }
                }
            }
            p { class: "ai-note",
                {tr(
                    "菜单、按钮和提示使用这种语言；没有另外设置时，AI 也用它写摘要和回译。",
                    "Used for menus, buttons and messages. Unless set otherwise, AI summaries and back-translations use it too.",
                )}
            }
            if let Some(e) = error() {
                p { class: "send-status error", role: "alert", {tr("无法保存界面语言。", "Could not save the display language.")} " {e}" }
            }
        }
        fieldset {
            legend { {tr("隐私", "Privacy")} }
            div { class: "settings-option",
                label { class: "settings-check",
                    input {
                        r#type: "checkbox",
                        checked: crate::settings::remote_images(),
                        oninput: move |e| if !crate::platform::WEBVIEW { set_images(e.checked()); },
                        onchange: move |e| if crate::platform::WEBVIEW { set_images(e.checked()); },
                    }
                    {tr("自动加载外部图片", "Load remote images automatically")}
                }
                p { class: "ai-note",
                    {tr(
                        "加载外部图片可能向发件人透露你的阅读时间。关闭后只显示邮件内嵌的图片。",
                        "Loading remote images can tell the sender when you read the message. When off, only images embedded in the message are shown.",
                    )}
                }
            }
            if let Some(e) = image_error() {
                p { class: "send-status error", role: "alert", {tr("设置已更改，但未能保存：", "Setting changed, but could not be saved: ")} "{e}" }
            }
        }
    }
}
