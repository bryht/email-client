//! 区分多个邮箱：每个账号一个颜色和简称，以及邮件栏顶部选择显示哪些邮箱的切换器。
//!
//! 隐藏的邮箱照常在后台同步和通知新邮件，切换只改变邮件列表、搜索和文件夹区显示的内容。
use crate::accounts::Mark;
use crate::lang::tr;
use dioxus::prelude::*;

/// 账号的颜色圆点，颜色之外还靠旁边的文字或 `title` 区分，不单靠颜色。
#[component]
pub fn AccountDot(color: &'static str) -> Element {
    rsx! { span { class: "account-dot", style: "background:{color}", aria_hidden: "true" } }
}

/// 账号的颜色细线，竖在行或按钮的左边。几个邮箱时按邮箱顺序上下分段。
/// 和圆点一样只作辅助，旁边的文字或 `title` 说明是哪个邮箱。
#[component]
pub fn AccountStripe(colors: Vec<&'static str>, #[props(default)] class: &'static str) -> Element {
    let background = stripe_background(&colors);
    rsx! { span { class: "account-stripe {class}", style: "background:{background}", aria_hidden: "true" } }
}

/// 细线的背景：一个颜色时为纯色，几个颜色时上下等分、硬分界。
pub fn stripe_background(colors: &[&str]) -> String {
    match colors {
        [] => "transparent".to_owned(),
        [one] => (*one).to_owned(),
        _ => {
            let step = 100.0 / colors.len() as f64;
            let stops = colors
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{c} {:.2}% {:.2}%", step * i as f64, step * (i + 1) as f64))
                .collect::<Vec<_>>()
                .join(", ");
            format!("linear-gradient(to bottom, {stops})")
        }
    }
}

/// 带颜色的账号简称，悬停时显示完整地址。`full` 时在简称后面附上地址。
#[component]
pub fn AccountTag(mark: Mark, #[props(default)] full: bool) -> Element {
    let show_address = full && mark.name != mark.address;
    rsx! {
        span { class: "account-tag", title: "{mark.address}",
            AccountDot { color: mark.color }
            span { class: "account-name", "{mark.name}" }
            if show_address { span { class: "account-address", "{mark.address}" } }
        }
    }
}

/// 切换器按钮上的文字：全部显示时为“全部邮箱”，否则列出显示中的邮箱简称。
pub fn view_label(marks: &[Mark], shown: &[bool]) -> String {
    if shown.iter().all(|&s| s) {
        return tr("全部邮箱", "All mailboxes").to_owned();
    }
    marks
        .iter()
        .zip(shown)
        .filter(|(_, s)| **s)
        .map(|(m, _)| m.name.as_str())
        .collect::<Vec<_>>()
        .join(tr("、", ", "))
}

/// 只显示第 `index` 个邮箱。
pub fn only(count: usize, index: usize) -> Vec<bool> {
    (0..count).map(|i| i == index).collect()
}

/// 勾选或取消一个邮箱；至少保留一个显示中的邮箱。
pub fn toggle(shown: &[bool], index: usize) -> Option<Vec<bool>> {
    let mut next = shown.to_vec();
    next[index] = !next[index];
    next.iter().any(|&s| s).then_some(next)
}

#[derive(Props, Clone, PartialEq)]
pub struct ViewSwitcherProps {
    pub marks: Vec<Mark>,
    /// 与 `marks` 一一对应：这个邮箱是否显示在列表中。
    pub shown: Vec<bool>,
    /// 各邮箱收件箱中的未读数量。
    pub unread: Vec<usize>,
    pub disabled: bool,
    pub on_change: EventHandler<Vec<bool>>,
    /// 菜单是否打开。由上层保存：同步完成后邮箱界面会重建，菜单不应因此关上。
    #[props(default)]
    pub open: Option<Signal<bool>>,
}

/// 邮件栏顶部的邮箱切换器：点邮箱名只看这个邮箱，勾选框可同时看几个。
/// 快捷键 Ctrl+0 显示全部邮箱，Ctrl+1…9 只看对应的邮箱（见 `shortcuts::mail_action`）。
#[component]
pub fn ViewSwitcher(props: ViewSwitcherProps) -> Element {
    let local = use_signal(|| false);
    let mut open = props.open.unwrap_or(local);
    let count = props.marks.len();
    let all_shown = props.shown.iter().all(|&s| s);
    let label = view_label(&props.marks, &props.shown);
    let total: usize = props
        .unread
        .iter()
        .zip(&props.shown)
        .filter(|(_, s)| **s)
        .map(|(n, _)| n)
        .sum();
    let on_change = props.on_change;
    let disabled = props.disabled;
    let mut choose = move |next: Vec<bool>| {
        open.set(false);
        if !disabled {
            on_change.call(next);
        }
    };
    let title = props
        .marks
        .iter()
        .zip(&props.shown)
        .filter(|(_, s)| **s)
        .map(|(m, _)| m.address.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let shown_colors: Vec<&'static str> = props
        .marks
        .iter()
        .zip(&props.shown)
        .filter(|(_, s)| **s)
        .map(|(m, _)| m.color)
        .collect();
    rsx! {
        div { class: "view-switch",
            onkeydown: move |e| if e.key() == Key::Named(NamedKey::Escape) && open() { e.stop_propagation(); open.set(false); },
            button { class: "view-switch-button", r#type: "button", title: "{title}",
                aria_expanded: "{open()}",
                aria_label: t!("显示的邮箱：{label}", "Showing: {label}"),
                onclick: move |_| open.toggle(),
                AccountStripe { class: "view-switch-stripe", colors: shown_colors }
                span { class: "view-switch-label", "{label}" }
                if total > 0 && !open() { span { class: "view-switch-count", "{total}" } }
                span { class: "view-switch-chevron", aria_hidden: "true", if open() { "▴" } else { "▾" } }
            }
            // 快捷键用的按钮：菜单关着也能点。
            button { hidden: true, "data-view": "0", tabindex: "-1", onclick: move |_| choose(vec![true; count]) }
            for i in 0..count.min(9) {
                button { key: "{i}", hidden: true, "data-view": "{i + 1}", tabindex: "-1", onclick: move |_| choose(only(count, i)) }
            }
            if open() {
                div { class: "view-switch-backdrop", onclick: move |_| open.set(false) }
                div { class: "view-switch-menu", role: "group", aria_label: tr("显示哪些邮箱", "Which mailboxes to show"),
                    button { class: if all_shown { "view-row view-all current" } else { "view-row view-all" }, r#type: "button",
                        disabled, aria_pressed: "{all_shown}", autofocus: true,
                        aria_label: tr("显示全部邮箱", "Show all mailboxes"), aria_keyshortcuts: "Control+0",
                        onclick: move |_| choose(vec![true; count]),
                        span { class: "view-row-name", {tr("全部邮箱", "All mailboxes")} }
                        span { class: "view-row-key", "Ctrl+0" }
                    }
                    for (i, m) in props.marks.iter().enumerate() {
                        {
                            let checked = props.shown.get(i).copied().unwrap_or(true);
                            let next = toggle(&props.shown, i);
                            let unread = props.unread.get(i).copied().unwrap_or(0);
                            let shown = props.shown.clone();
                            let alone = checked && shown.iter().filter(|&&s| s).count() == 1;
                            rsx! {
                                div { key: "{m.address}", class: if alone { "view-row current" } else { "view-row" },
                                    input { r#type: "checkbox", checked, disabled: disabled || next.is_none(),
                                        aria_label: t!("同时显示 {}", "Also show {}", m.address),
                                        title: if next.is_none() { tr("至少显示一个邮箱", "At least one mailbox stays shown") } else { tr("同时显示这个邮箱", "Show this mailbox too") },
                                        onchange: move |_| if let Some(next) = toggle(&shown, i) { on_change.call(next) },
                                    }
                                    button { class: "view-only", r#type: "button", disabled,
                                        title: t!("只看 {}", "Show only {}", m.address),
                                        aria_label: t!("只看 {}", "Show only {}", m.address),
                                        aria_keyshortcuts: (i < 9).then(|| format!("Control+{}", i + 1)),
                                        onclick: move |_| choose(only(count, i)),
                                        AccountStripe { colors: vec![m.color] }
                                        span { class: "view-row-text",
                                            span { class: "view-row-name", "{m.name}" }
                                            if m.name != m.address { span { class: "view-row-address", "{m.address}" } }
                                        }
                                        if unread > 0 { span { class: "view-row-count", aria_label: t!("{unread} 封未读", "{unread} unread"), "{unread}" } }
                                        if i < 9 { span { class: "view-row-key", "Ctrl+{i + 1}" } }
                                    }
                                }
                            }
                        }
                    }
                    p { class: "view-switch-hint ai-note",
                        {tr("点邮箱名只看这个邮箱，勾选可同时看几个。隐藏的邮箱照常同步和通知新邮件。可在“设置 › 邮箱账号”中改名称和颜色。", "Click a name to show only that mailbox, or tick several. Hidden mailboxes still sync and notify you of new mail. Rename them or change colors in Settings › Mail accounts.")}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(name: &str) -> Mark {
        Mark {
            name: name.into(),
            address: format!("{name}@example.com"),
            color: "#000",
        }
    }

    #[test]
    fn label_names_the_shown_mailboxes() {
        let marks = [mark("Work"), mark("Home"), mark("Old")];
        assert_eq!(
            view_label(&marks, &[true, true, true]),
            tr("全部邮箱", "All mailboxes")
        );
        assert_eq!(view_label(&marks, &[false, true, false]), "Home");
        assert_eq!(
            view_label(&marks, &[true, false, true]),
            format!("Work{}Old", tr("、", ", "))
        );
    }

    #[test]
    fn stripe_splits_colors_top_to_bottom() {
        assert_eq!(stripe_background(&["#00f"]), "#00f");
        assert_eq!(
            stripe_background(&["#00f", "#f00"]),
            "linear-gradient(to bottom, #00f 0.00% 50.00%, #f00 50.00% 100.00%)"
        );
    }

    #[test]
    fn the_last_shown_mailbox_cannot_be_hidden() {
        assert_eq!(toggle(&[true, true], 0), Some(vec![false, true]));
        assert_eq!(toggle(&[false, true], 1), None);
        assert_eq!(toggle(&[false, true], 0), Some(vec![true, true]));
        assert_eq!(only(3, 1), [false, true, false]);
    }
}
