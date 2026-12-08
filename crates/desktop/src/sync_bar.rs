//! 邮件栏顶部：当前查看的邮箱、写信和同步；同步状态放在栏底。
//!
//! 这一栏只有 240–272px 宽。邮箱名单独占一行，不再和两个按钮挤在同一行被截成省略号。
//! 状态（同步结果、错误）会随时出现和消失，所以不放在顶部：放在顶部会把整个列表推下去，
//! 点击位置跟着变。放在栏底，列表是弹性高度，出现状态时行不动，只是底边收一点。
//! 状态允许换行，错误信息才读得全。

use crate::account_view::ViewSwitcher;
use crate::accounts::Mark;
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use dioxus::prelude::*;

#[derive(Props, Clone, PartialEq)]
pub struct SyncBarProps {
    /// 只有一个邮箱时显示它的地址；有多个邮箱时改为显示切换器（`marks` 不为空）。
    pub account: Option<String>,
    /// 各邮箱的颜色和简称；只有一个邮箱时为空。
    #[props(default)]
    pub marks: Vec<Mark>,
    /// 与 `marks` 一一对应：是否显示在邮件列表中。
    #[props(default)]
    pub shown: Vec<bool>,
    /// 各邮箱的未读数量。
    #[props(default)]
    pub unread: Vec<usize>,
    #[props(default)]
    pub on_view: EventHandler<Vec<bool>>,
    /// 发送、分析或处理新邮件时不能切换；同步中可以（写信框同步前已保存，同步时锁定）。
    #[props(default)]
    pub view_disabled: bool,
    /// 切换器菜单是否打开，见 `ViewSwitcherProps::open`。
    #[props(default)]
    pub view_menu: Option<Signal<bool>>,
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
            if !props.marks.is_empty() {
                ViewSwitcher { marks: props.marks.clone(), shown: props.shown.clone(), unread: props.unread.clone(),
                    disabled: props.view_disabled, on_change: props.on_view, open: props.view_menu }
            } else if let Some(account) = &props.account {
                div { class: "sync-account", title: "{account}", "{account}" }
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

/// 邮件栏底部的同步状态；没有状态时不占位。同步顺利时没有状态，只有出错或需要留意时才显示，
/// 并可以点右侧的 × 关掉。
/// 同步期间“同步”按钮已经写着“同步中…”，不再重复同一句话。
#[component]
pub fn SyncStatus(status: Option<String>, syncing: bool, on_dismiss: EventHandler<()>) -> Element {
    let Some(status) = status.filter(|_| !syncing) else {
        return VNode::empty();
    };
    rsx! {
        div { class: "sync-status ai-note", role: "status",
            span { class: "sync-status-text", "{status}" }
            button { class: "sync-status-close", title: tr("关闭", "Dismiss"), aria_label: tr("关闭同步提示", "Dismiss sync message"),
                onclick: move |_| on_dismiss.call(()),
                Glyph { icon: Icon::Close } }
        }
    }
}

/// 邮件栏顶部的写信按钮；写信框已打开时停用。
#[component]
fn ComposeButton(disabled: bool, on_compose: EventHandler<()>) -> Element {
    rsx! {
        button { class: "primary small compose-button", disabled, title: tr("写新邮件（C）", "New message (C)"),
            aria_label: tr("写信", "Compose"),
            onclick: move |_| on_compose.call(()),
            Glyph { icon: Icon::Compose } span { {tr("写信", "Compose")} } }
    }
}
