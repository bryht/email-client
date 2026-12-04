//! 邮件栏顶部：当前查看的邮箱、写信和同步；同步状态放在栏底。
//!
//! 这一栏只有 240–272px 宽。邮箱名单独占一行，不再和两个按钮挤在同一行被截成省略号。
//! 状态（同步结果、错误）会随时出现和消失，所以不放在顶部：放在顶部会把整个列表推下去，
//! 点击位置跟着变。放在栏底，列表是弹性高度，出现状态时行不动，只是底边收一点。
//! 状态允许换行，错误信息才读得全。

use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use dioxus::prelude::*;

#[derive(Props, Clone, PartialEq)]
pub struct SyncBarProps {
    /// 当前查看的邮箱：账号地址，或“全部邮箱”。
    pub account: Option<String>,
    /// 鼠标悬停在邮箱名上时显示的说明；“全部邮箱”视图用它列出各个账号。
    pub account_title: Option<String>,
    pub syncing: bool,
    /// 没有可同步的账号时不显示同步按钮。
    pub can_sync: bool,
    pub sync_disabled: bool,
    pub on_sync: EventHandler<()>,
    /// 自测模式不显示写信按钮。
    pub show_compose: bool,
    pub compose_disabled: bool,
    pub on_compose: EventHandler<()>,
}

#[component]
pub fn SyncBar(props: SyncBarProps) -> Element {
    let on_sync = props.on_sync;
    rsx! {
        div { class: "sync-bar",
            if let Some(account) = &props.account {
                div { class: "sync-account",
                    title: "{props.account_title.as_ref().unwrap_or(account)}",
                    "{account}" }
            }
            if props.show_compose || props.can_sync {
                div { class: "sync-actions",
                    if props.show_compose {
                        ComposeButton { disabled: props.compose_disabled, on_compose: props.on_compose }
                    }
                    if props.can_sync {
                        button { class: "ghost small sync-button", disabled: props.sync_disabled,
                            onclick: move |_| on_sync.call(()),
                            Glyph { icon: Icon::Sync }
                            if props.syncing { {tr("同步中…", "Syncing…")} } else { {tr("同步", "Sync")} } }
                    }
                }
            }
        }
    }
}

/// 邮件栏底部的同步状态；没有状态时不占位。
/// 同步期间“同步”按钮已经写着“同步中…”，不再重复同一句话。
#[component]
pub fn SyncStatus(status: Option<String>, syncing: bool) -> Element {
    let Some(status) = status.filter(|_| !syncing) else {
        return VNode::empty();
    };
    rsx! { div { class: "sync-status ai-note", role: "status", "{status}" } }
}

/// 邮件栏顶部的写信按钮；写信框已打开时停用。
#[component]
fn ComposeButton(disabled: bool, on_compose: EventHandler<()>) -> Element {
    rsx! {
        button { class: "primary small compose-button", disabled, title: tr("写新邮件（C）", "New message (C)"),
            onclick: move |_| on_compose.call(()),
            Glyph { icon: Icon::Compose } span { {tr("写信", "Compose")} } }
    }
}
