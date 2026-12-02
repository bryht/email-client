//! “设置”窗口：左侧列出各个设置项（邮箱账号、AI 设置），右侧显示所选的一项。
//!
//! 打开设置时暂停后台同步。更改邮箱账号会重新载入邮箱界面，所以只有打开前写信框已保存、
//! 也没有进行中的同步或发送时，才能在“邮箱账号”中切换或连接账号。

use crate::account_panel::AccountPanel;
use crate::accounts::{Accounts, Profile};
use crate::ai_settings::AiSettingsPanel;
use crate::icons::{Glyph, Icon};
use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsTab {
    Accounts,
    Ai,
}

impl SettingsTab {
    const ALL: [SettingsTab; 2] = [SettingsTab::Accounts, SettingsTab::Ai];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Accounts => "邮箱账号",
            SettingsTab::Ai => "AI 设置",
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsTab::Accounts => Icon::Account,
            SettingsTab::Ai => Icon::Sparkle,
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
    active: Option<String>,
    suggested: Option<Profile>,
    on_selected: EventHandler<Accounts>,
) -> Element {
    let busy = use_signal(|| false);
    let Some(current) = state() else {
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
                    "打开设置时正在同步、发送或分析邮件，或者未能保存正在写的邮件，暂时不能更改邮箱账号。请关闭设置，稍后再打开。"
                }
            },
            None => rsx! { AccountPanel { accounts, active, suggested, busy, on_selected } },
        },
        SettingsTab::Ai => rsx! { AiSettingsPanel { busy } },
    };
    rsx! {
        div { class: "account-backdrop",
            section { class: "settings-dialog", role: "dialog", "aria-modal": "true", "aria-labelledby": "settings-title",
                onkeydown: move |e| if e.key() == Key::Escape { close() },
                nav { class: "settings-nav", aria_label: "设置项",
                    h2 { id: "settings-title", "设置" }
                    for tab in SettingsTab::ALL {
                        button { key: "{tab.label()}",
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
                        button { class: "ghost", autofocus: true, disabled: busy(), onclick: move |_| close(), "关闭" }
                    }
                    {body}
                }
            }
        }
    }
}
