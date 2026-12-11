//! Blitz 没有日期、时间输入框：用文本框代替，并补上浏览器里同类控件的用法。
//!
//! - 输入宽松：`2026-1-5`、`2026/01/05`、`20260105`、`9:30`、`930`、`9` 都认，离开输入框时改成标准写法；
//! - ↑↓ 按天或 15 分钟调整，PageUp/PageDown 按月或 1 小时调整；
//! - 日期旁有日历按钮（或按 Alt+↓）打开月历：方向键按天、按周移动，PageUp/PageDown 换月，
//!   Enter 或空格选中，Esc 收起；
//! - 内容无法识别时标为无效（`aria-invalid`），保存时照常由表单报错。
use crate::lang::tr;
use dioxus::prelude::*;
use jiff::ToSpan;
use jiff::civil::{Date, Time};
use std::collections::HashMap;
use std::rc::Rc;

/// 宽松地读日期：年、月、日之间可以用 `-`、`/`、`.`、空格或“年月日”分隔，也可以写成 8 位数字。
pub fn lenient_date(text: &str) -> Option<Date> {
    let text = text.trim();
    if text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit()) {
        return Date::new(
            text[..4].parse().ok()?,
            text[4..6].parse().ok()?,
            text[6..].parse().ok()?,
        )
        .ok();
    }
    let parts: Vec<&str> = text
        .split(['-', '/', '.', ' ', '年', '月', '日'])
        .filter(|part| !part.is_empty())
        .collect();
    let [year, month, day] = parts[..] else {
        return None;
    };
    Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?).ok()
}

/// 宽松地读时间：`9:30`、`9.30`、`09：30`、`930`、`0930`，只写小时（`9`）时为整点。
pub fn lenient_time(text: &str) -> Option<Time> {
    let text = text.trim();
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (hour, minute) = if let Some((hour, minute)) = text.split_once([':', '.', '：']) {
        (hour.trim(), minute.trim())
    } else if digits && (3..=4).contains(&text.len()) {
        text.split_at(text.len() - 2)
    } else if digits && text.len() <= 2 {
        (text, "0")
    } else {
        return None;
    };
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

fn ymd(date: Date) -> String {
    date.strftime("%Y-%m-%d").to_string()
}

/// 时间按 15 分钟的刻度调整：不在刻度上时先对齐到相邻刻度。一天之内循环。
fn step_time(time: Time, steps: i32) -> Time {
    let minutes = i32::from(time.hour()) * 60 + i32::from(time.minute());
    let snapped = if steps > 0 {
        (minutes / 15 + steps) * 15
    } else {
        ((minutes + 14) / 15 + steps) * 15
    };
    let minutes = snapped.rem_euclid(24 * 60);
    Time::new((minutes / 60) as i8, (minutes % 60) as i8, 0, 0).unwrap_or(time)
}

fn month_title(month: Date) -> String {
    if tr("中", "en") == "中" {
        format!("{} 年 {} 月", month.year(), month.month())
    } else {
        month.strftime("%B %Y").to_string()
    }
}

fn day_name(date: Date) -> String {
    if tr("中", "en") == "中" {
        format!("{} 年 {} 月 {} 日", date.year(), date.month(), date.day())
    } else {
        date.strftime("%A, %B %-d, %Y").to_string()
    }
}

/// 日期或时间输入框（`time` 为 true 时是时间）。值的格式与 `<input type="date|time">` 相同。
///
/// 输入框不受控：只在 `revision` 变化或本控件改值时写回 Blitz，避免重绘吞掉正在输入的字。
#[component]
pub fn NativeDateTime(
    value: String,
    label: &'static str,
    time: bool,
    disabled: bool,
    #[props(default)] revision: u64,
    on_value: EventHandler<String>,
) -> Element {
    let format = if time { "HH:MM" } else { "YYYY-MM-DD" };
    let mut applied = use_signal(|| revision);
    // 最近一次写给输入框的值，和输入框中当前的文字。
    let mut rendered = use_signal(|| value.clone());
    let mut text = use_signal(|| value.clone());
    // 要写的值与上次写的相同时（用户改过文字），先清空一帧再写，Blitz 才会更新输入框。
    let mut pending = use_signal(|| None::<String>);
    use_effect(use_reactive!(|(value, revision)| {
        if revision != *applied.peek() {
            applied.set(revision);
            rendered.set(value.clone());
            text.set(value);
        }
    }));
    use_effect(move || {
        if let Some(value) = pending() {
            pending.set(None);
            rendered.set(value);
        }
    });
    let mut show = move |value: String| {
        text.set(value.clone());
        if *rendered.peek() == value {
            rendered.set(String::new());
            pending.set(Some(value.clone()));
        } else {
            rendered.set(value.clone());
        }
        on_value.call(value);
    };

    let today = jiff::Zoned::now().date();
    let mut open = use_signal(|| false);
    let mut month = use_signal(|| today.first_of_month());
    let mut active = use_signal(|| today);
    let mut input = use_signal(|| None::<Rc<MountedData>>);
    let mut cells = use_signal(HashMap::<Date, Rc<MountedData>>::new);
    // 焦点移出整个控件时收起月历。焦点在控件内移动时先失焦再聚焦，等到事件处理完再判断。
    let mut inside = use_signal(|| false);

    let focus = |target: Option<Rc<MountedData>>| {
        if let Some(target) = target {
            spawn(async move {
                let _ = target.set_focus(true).await;
            });
        }
    };
    // 月历中要获得焦点的格子。换到新的月份时要等重绘后才有对应的格子，所以放在 effect 里。
    let mut want_focus = use_signal(|| false);
    use_effect(move || {
        let date = active();
        if want_focus()
            && let Some(cell) = cells().get(&date).cloned()
        {
            want_focus.set(false);
            spawn(async move {
                let _ = cell.set_focus(true).await;
            });
        }
    });
    let mut move_to = move |date: Date| {
        active.set(date);
        month.set(date.first_of_month());
        want_focus.set(true);
    };
    let mut open_picker = move || {
        let date = lenient_date(&text.peek()).unwrap_or(today);
        open.set(true);
        move_to(date);
    };
    let mut close = move |refocus: bool| {
        open.set(false);
        if refocus {
            focus(input.peek().clone());
        }
    };
    let mut choose = move |date: Date| {
        show(ymd(date));
        close(true);
    };

    let current = text();
    let valid = current.trim().is_empty()
        || if time {
            lenient_time(&current).is_some()
        } else {
            lenient_date(&current).is_some()
        };
    let expanded = open() && !disabled;

    let field_keydown = move |e: KeyboardEvent| {
        if disabled {
            return;
        }
        let key = e.key();
        if !time && key == Key::Named(NamedKey::ArrowDown) && e.modifiers().alt() {
            e.prevent_default();
            open_picker();
            return;
        }
        let steps = match key {
            Key::Named(NamedKey::ArrowUp) => 1,
            Key::Named(NamedKey::ArrowDown) => -1,
            Key::Named(NamedKey::PageUp) => 1,
            Key::Named(NamedKey::PageDown) => -1,
            Key::Named(NamedKey::Escape) if open() => {
                e.prevent_default();
                e.stop_propagation();
                close(true);
                return;
            }
            _ => return,
        };
        let big = matches!(key, Key::Named(NamedKey::PageUp | NamedKey::PageDown));
        e.prevent_default();
        let text = text.peek().clone();
        let next = if time {
            let base = lenient_time(&text).unwrap_or(Time::midnight());
            let time = if big {
                base.wrapping_add((steps as i64).hours())
            } else {
                step_time(base, steps)
            };
            time.strftime("%H:%M").to_string()
        } else {
            let base = lenient_date(&text).unwrap_or(today);
            let span = if big {
                (steps as i64).months()
            } else {
                (steps as i64).days()
            };
            ymd(base.checked_add(span).unwrap_or(base))
        };
        show(next);
    };

    let grid_keydown = move |e: KeyboardEvent| {
        let from = active();
        let key = e.key();
        if key == Key::Named(NamedKey::Enter) || key == Key::Character(" ".into()) {
            e.prevent_default();
            e.stop_propagation();
            choose(from);
            return;
        }
        let next = match key {
            Key::Named(NamedKey::ArrowLeft) => from.checked_sub(1.day()),
            Key::Named(NamedKey::ArrowRight) => from.checked_add(1.day()),
            Key::Named(NamedKey::ArrowUp) => from.checked_sub(1.week()),
            Key::Named(NamedKey::ArrowDown) => from.checked_add(1.week()),
            Key::Named(NamedKey::PageUp) => from.checked_sub(1.month()),
            Key::Named(NamedKey::PageDown) => from.checked_add(1.month()),
            Key::Named(NamedKey::Home) => {
                from.checked_sub(i64::from(from.weekday().to_monday_zero_offset()).days())
            }
            Key::Named(NamedKey::End) => {
                from.checked_add(i64::from(6 - from.weekday().to_monday_zero_offset()).days())
            }
            Key::Named(NamedKey::Escape) => {
                e.prevent_default();
                e.stop_propagation();
                close(true);
                return;
            }
            Key::Named(NamedKey::Tab) => {
                open.set(false);
                return;
            }
            _ => return,
        };
        e.prevent_default();
        e.stop_propagation();
        if let Ok(next) = next {
            move_to(next);
        }
    };

    let shown = month();
    let start = shown
        .checked_sub(i64::from(shown.weekday().to_monday_zero_offset()).days())
        .unwrap_or(shown);
    let days: Vec<Date> = (0..42)
        .filter_map(|i| start.checked_add((i as i64).days()).ok())
        .collect();
    let chosen = lenient_date(&current);
    let weekdays = [
        tr("一", "Mo"),
        tr("二", "Tu"),
        tr("三", "We"),
        tr("四", "Th"),
        tr("五", "Fr"),
        tr("六", "Sa"),
        tr("日", "Su"),
    ];
    let title = month_title(shown);
    let focused = active();

    rsx! {
        div { class: if time { "native-date native-time" } else { "native-date" },
            onfocusin: move |_| inside.set(true),
            onfocusout: move |_| {
                inside.set(false);
                spawn(async move {
                    if !*inside.peek() {
                        open.set(false);
                    }
                });
            },
            input { r#type: "text", class: "native-event-date-time", disabled,
                aria_label: "{label} ({format})", placeholder: format,
                aria_invalid: if !valid { "true" },
                onmounted: move |e| input.set(Some(e.data())),
                oninput: move |event| {
                    let value = event.value();
                    text.set(value.clone());
                    on_value.call(value);
                },
                onkeydown: field_keydown,
                onblur: move |_| {
                    let current = text.peek().clone();
                    let canonical = if time {
                        lenient_time(&current).map(|t| t.strftime("%H:%M").to_string())
                    } else {
                        lenient_date(&current).map(ymd)
                    };
                    if let Some(canonical) = canonical && canonical != current {
                        show(canonical);
                    }
                },
                ..crate::platform::initial_field(&rendered()),
            }
            if !time {
                button { r#type: "button", class: "native-date-toggle", disabled,
                    aria_label: t_choose(label), aria_haspopup: "dialog", aria_expanded: "{expanded}",
                    onclick: move |_| if open() { close(true) } else { open_picker() },
                    span { aria_hidden: "true", "▦" }
                }
                // 保留节点，让 Blitz 在月历收起时仍能访问上一帧的布局子节点。
                div { class: "native-date-picker", role: "dialog", aria_label: t_choose(label), hidden: !expanded,
                    // 点月历中的空白或换月按钮时焦点不动，月历不因失焦收起。
                    onmousedown: move |e| e.prevent_default(),
                    div { class: "native-date-head",
                        button { r#type: "button", class: "native-date-nav", tabindex: "-1",
                            aria_label: tr("上个月", "Previous month"),
                            onclick: move |_| move_to(focused.checked_sub(1.month()).unwrap_or(focused)),
                            "‹"
                        }
                        span { class: "native-date-title", aria_live: "polite", "{title}" }
                        button { r#type: "button", class: "native-date-nav", tabindex: "-1",
                            aria_label: tr("下个月", "Next month"),
                            onclick: move |_| move_to(focused.checked_add(1.month()).unwrap_or(focused)),
                            "›"
                        }
                    }
                    div { class: "native-date-grid", role: "grid", aria_label: "{title}", onkeydown: grid_keydown,
                        for name in weekdays {
                            span { class: "native-date-weekday", aria_hidden: "true", "{name}" }
                        }
                        for day in days {
                            button { key: "{day}", r#type: "button",
                                class: "native-date-day",
                                class: if day.first_of_month() != shown { "outside" },
                                class: if day == today { "today" },
                                class: if day == focused { "active" },
                                role: "gridcell",
                                tabindex: if day == focused { "0" } else { "-1" },
                                aria_label: day_name(day),
                                aria_selected: "{chosen == Some(day)}",
                                aria_current: if day == today { "date" },
                                onmounted: move |e| { cells.write().insert(day, e.data()); },
                                onclick: move |_| choose(day),
                                "{day.day()}"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn t_choose(label: &'static str) -> String {
    if tr("中", "en") == "中" {
        format!("选择{label}")
    } else {
        format!("Choose {}", label.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_leniently() {
        let want = Date::new(2026, 1, 5).unwrap();
        for text in [
            "2026-01-05",
            "2026-1-5",
            "2026/1/5",
            "2026.01.05",
            " 20260105 ",
            "2026年1月5日",
        ] {
            assert_eq!(lenient_date(text), Some(want), "{text}");
        }
        for text in [
            "",
            "2026-13-01",
            "2026-02-30",
            "5/1",
            "tomorrow",
            "2026-01-05-1",
        ] {
            assert_eq!(lenient_date(text), None, "{text}");
        }
    }

    #[test]
    fn reads_times_leniently() {
        let want = Time::new(9, 30, 0, 0).unwrap();
        for text in ["09:30", "9:30", "9.30", "9：30", "930", "0930"] {
            assert_eq!(lenient_time(text), Some(want), "{text}");
        }
        assert_eq!(lenient_time("9"), Time::new(9, 0, 0, 0).ok());
        for text in ["", "24:00", "9:60", "12345", "noon"] {
            assert_eq!(lenient_time(text), None, "{text}");
        }
    }

    #[test]
    fn steps_time_on_quarter_hours() {
        let at = |h, m| Time::new(h, m, 0, 0).unwrap();
        assert_eq!(step_time(at(9, 7), 1), at(9, 15));
        assert_eq!(step_time(at(9, 7), -1), at(9, 0));
        assert_eq!(step_time(at(9, 15), 1), at(9, 30));
        assert_eq!(step_time(at(9, 15), -1), at(9, 0));
        assert_eq!(step_time(at(23, 45), 1), at(0, 0));
        assert_eq!(step_time(at(0, 0), -1), at(23, 45));
    }
}
