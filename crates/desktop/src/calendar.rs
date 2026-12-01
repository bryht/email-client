//! Calendar 入口（PLAN 第 3 节）：按周显示 Outlook 账号的日历事件，只读。
//! 同步时刷新的缓存覆盖今天前 7 天到后 60 天；翻到范围以外的周时直接向 Graph 读取。
use crate::collection::Source;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use dioxus::prelude::*;
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{CalendarCache, CalendarEvent, load_cache};
use std::collections::BTreeMap;

/// 本地某天 0 点对应的 UTC 秒（夏令时跳过 0 点时取当天最早的时刻）。
fn midnight<Tz: TimeZone>(tz: &Tz, date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).expect("midnight");
    tz.from_local_datetime(&naive)
        .earliest()
        .map_or_else(|| naive.and_utc().timestamp(), |t| t.timestamp())
}

/// 一周（周一开始）的日期和对应的 UTC 秒范围 `[from, to)`。
pub fn week<Tz: TimeZone>(tz: &Tz, today: NaiveDate, offset: i64) -> (NaiveDate, i64, i64) {
    let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()))
        + Duration::weeks(offset);
    (
        monday,
        midnight(tz, monday),
        midnight(tz, monday + Duration::days(7)),
    )
}

/// 全天事件按日期判断；定时事件按本地时区的当天范围判断。
pub fn on_day<'a, Tz: TimeZone>(
    tz: &Tz,
    date: NaiveDate,
    events: &'a [(usize, CalendarEvent)],
) -> Vec<&'a (usize, CalendarEvent)> {
    let (from, to) = (midnight(tz, date), midnight(tz, date + Duration::days(1)));
    let day = date
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
        .timestamp();
    let mut found: Vec<_> = events
        .iter()
        .filter(|(_, e)| {
            if e.all_day {
                e.start <= day && day < e.end
            } else {
                e.start < to && e.end.max(e.start + 1) > from
            }
        })
        .collect();
    found.sort_by_key(|(_, e)| (!e.all_day, e.start, e.end));
    found
}

fn local(ts: i64) -> DateTime<Local> {
    Utc.timestamp_opt(ts, 0)
        .single()
        .unwrap_or_default()
        .with_timezone(&Local)
}

/// 定时事件的时间段；跨天时写明日期。
fn span(event: &CalendarEvent, date: NaiveDate) -> String {
    if event.all_day {
        return "全天".into();
    }
    let (start, end) = (local(event.start), local(event.end));
    let part = |t: DateTime<Local>| {
        if t.date_naive() == date {
            t.format("%H:%M").to_string()
        } else {
            t.format("%-m月%-d日 %H:%M").to_string()
        }
    };
    format!("{}–{}", part(start), part(end))
}

fn show_as(value: &str) -> Option<&'static str> {
    match value {
        "tentative" => Some("暂定"),
        "oof" => Some("外出"),
        "free" => Some("空闲"),
        "workingElsewhere" => Some("在别处办公"),
        _ => None,
    }
}

const WEEKDAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

/// 一个 Outlook 邮箱在这一周的事件，或读取失败的原因。
type Loaded = Result<Vec<CalendarEvent>, String>;

#[derive(Clone, PartialEq)]
struct Calendar {
    index: usize,
    account: AccountConfig,
    dir: std::path::PathBuf,
}

/// 读取一周：缓存覆盖这一周时用缓存，否则向服务器读取（只用已保存的登录）。
fn load_week(calendar: &Calendar, managed: bool, from: i64, to: i64) -> (Loaded, Option<i64>) {
    let address = calendar.account.address();
    match load_cache(&calendar.dir, address) {
        Ok(Some(cache)) if cache.covers(from, to) => {
            return (
                Ok(cache.between(from, to).cloned().collect()),
                Some(cache.fetched_at),
            );
        }
        Err(e) => return (Err(e.to_string()), None),
        _ => {}
    }
    let credentials = mail_sync::credentials::KeyringStore::for_desktop_account(managed);
    let result = calendar
        .account
        .connection(credentials, LoginMode::SavedOnly)
        .and_then(|mut c| c.calendar(from, to))
        .map(Option::unwrap_or_default)
        .map_err(|e| e.to_string());
    (result, None)
}

/// 重新读取缓存范围（“刷新”按钮）。
fn refresh(calendar: &Calendar, managed: bool) -> Result<Option<CalendarCache>, String> {
    let credentials = mail_sync::credentials::KeyringStore::for_desktop_account(managed);
    calendar
        .account
        .connection(credentials, LoginMode::SavedOnly)
        .and_then(|mut c| c.sync_calendar(&calendar.dir))
        .map_err(|e| e.to_string())
}

#[component]
pub fn CalendarView(
    sources: Vec<Source>,
    /// 按来源邮箱给出的地址，只有一个邮箱时为空。
    labels: Vec<String>,
    /// 每次同步后加一，重新读取缓存。
    revision: u64,
    managed: bool,
) -> Element {
    let calendars: Vec<Calendar> = sources
        .iter()
        .enumerate()
        .filter_map(|(index, s)| match (&s.account, &s.directory) {
            (Some(account @ AccountConfig::Outlook { .. }), Some(dir)) => Some(Calendar {
                index,
                account: account.clone(),
                dir: dir.clone(),
            }),
            _ => None,
        })
        .collect();
    let has_gmail = sources
        .iter()
        .any(|s| matches!(s.account, Some(AccountConfig::Gmail { .. })));
    let mut offset = use_signal(|| 0i64);
    let mut reload = use_signal(|| 0u64);
    let mut busy = use_signal(|| false);
    let mut refresh_errors = use_signal(Vec::<String>::new);
    // 来源序号 → (这一周的事件或错误, 缓存时间)。
    let mut loaded = use_signal(|| None::<BTreeMap<usize, (Loaded, Option<i64>)>>);
    let today = Local::now().date_naive();
    let (monday, _, _) = week(&Local, today, offset());
    let calendars_key = calendars.clone();
    use_effect(use_reactive!(|(revision, calendars_key)| {
        // 同步（revision）、刷新或翻页后重新读取。
        let _ = (revision, reload(), offset());
        let (_, from, to) = week(&Local, Local::now().date_naive(), *offset.peek());
        loaded.set(None);
        let list = calendars_key.clone();
        spawn(async move {
            let (tx, rx) = futures_channel::oneshot::channel();
            std::thread::spawn(move || {
                let result: BTreeMap<_, _> = list
                    .iter()
                    .map(|c| (c.index, load_week(c, managed, from, to)))
                    .collect();
                let _ = tx.send(result);
            });
            if let Ok(result) = rx.await {
                // 期间又翻了一周时丢弃旧结果。
                if week(&Local, Local::now().date_naive(), *offset.peek()).1 == from {
                    loaded.set(Some(result));
                }
            }
        });
    }));
    let on_refresh = {
        let list = calendars.clone();
        move |_| {
            if busy() {
                return;
            }
            busy.set(true);
            let list = list.clone();
            spawn(async move {
                let (tx, rx) = futures_channel::oneshot::channel();
                std::thread::spawn(move || {
                    let errors: Vec<String> = list
                        .iter()
                        .filter_map(|c| {
                            refresh(c, managed)
                                .err()
                                .map(|e| format!("{}：{e}", c.account.address()))
                        })
                        .collect();
                    let _ = tx.send(errors);
                });
                refresh_errors.set(
                    rx.await
                        .unwrap_or_else(|_| vec!["刷新日历的后台任务意外结束".into()]),
                );
                busy.set(false);
                reload += 1;
            });
        }
    };

    let state = loaded();
    let mut events: Vec<(usize, CalendarEvent)> = Vec::new();
    let mut errors: Vec<String> = refresh_errors()
        .into_iter()
        .map(|e| format!("刷新失败 · {e}"))
        .collect();
    let mut fetched_at: Option<i64> = None;
    if let Some(state) = &state {
        for (index, (result, cached)) in state {
            match result {
                Ok(list) => events.extend(list.iter().cloned().map(|e| (*index, e))),
                Err(e) => {
                    let address = sources[*index].account.as_ref().map_or("", |a| a.address());
                    errors.push(format!("{address}：{e}"));
                }
            }
            if let Some(at) = cached {
                fetched_at = Some(fetched_at.map_or(*at, |old| old.min(*at)));
            }
        }
    }
    let sunday = monday + Duration::days(6);
    let title = if monday.month() == sunday.month() {
        format!(
            "{}年{}月{}日 – {}日",
            monday.year(),
            monday.month(),
            monday.day(),
            sunday.day()
        )
    } else {
        format!(
            "{}年{}月{}日 – {}月{}日",
            monday.year(),
            monday.month(),
            monday.day(),
            sunday.month(),
            sunday.day()
        )
    };
    rsx! {
        section { class: "calendar", aria_label: "日历",
            header { class: "mail-header calendar-header",
                div {
                    h1 { "日历" }
                    div { class: "meta", "{title}" }
                }
                div { class: "calendar-nav",
                    button { class: "ghost small", onclick: move |_| offset -= 1, "上一周" }
                    button { class: "ghost small", disabled: offset() == 0, onclick: move |_| offset.set(0), "本周" }
                    button { class: "ghost small", onclick: move |_| offset += 1, "下一周" }
                    if !calendars.is_empty() {
                        button { class: "ghost small", disabled: busy(), onclick: on_refresh,
                            if busy() { "正在刷新…" } else { "刷新" } }
                    }
                }
            }
            div { class: "calendar-body",
                if calendars.is_empty() {
                    p { class: "search-empty", "Calendar 显示 Outlook.com 和 Microsoft 365 账号的日历。请在“邮箱账号”中连接 Outlook 账号。" }
                } else {
                    if has_gmail { p { class: "ai-note", "Gmail 账号的日历暂不显示。" } }
                    for error in errors { p { class: "send-status error", "{error}" } }
                    if state.is_none() {
                        p { class: "ai-note", "正在读取日程……" }
                    } else {
                        if let Some(at) = fetched_at { p { class: "ai-note", {format!("日程更新于 {}", local(at).format("%-m月%-d日 %H:%M"))} } }
                        for n in 0..7i64 {
                            {
                                let date = monday + Duration::days(n);
                                let list = on_day(&Local, date, &events);
                                let is_today = date == today;
                                rsx! {
                                    div { key: "{date}", class: if is_today { "calendar-day today" } else { "calendar-day" },
                                        div { class: "calendar-date",
                                            span { class: "calendar-weekday", "{WEEKDAYS[n as usize]}" }
                                            span { "{date.month()}月{date.day()}日" }
                                            if is_today { span { class: "tag", "今天" } }
                                        }
                                        if list.is_empty() {
                                            div { class: "calendar-empty", "没有安排" }
                                        }
                                        for (index, event) in list {
                                            div { key: "{index}:{event.id}", class: if event.cancelled { "calendar-event cancelled" } else { "calendar-event" },
                                                div { class: "calendar-time", "{span(event, date)}" }
                                                div { class: "calendar-text",
                                                    div { class: "calendar-subject",
                                                        "{event.subject}"
                                                        if event.cancelled { span { class: "tag", "已取消" } }
                                                        if let Some(tag) = show_as(&event.show_as) { span { class: "tag", "{tag}" } }
                                                    }
                                                    if !event.location.is_empty() { div { class: "meta", "地点：{event.location}" } }
                                                    if !event.organizer.is_empty() { div { class: "meta", "组织者：{event.organizer}" } }
                                                    if let Some(label) = labels.get(*index) { div { class: "ai-note", "{label}" } }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    const DAY: i64 = 86_400;

    fn event(id: &str, start: i64, end: i64, all_day: bool) -> (usize, CalendarEvent) {
        (
            0,
            CalendarEvent {
                id: id.into(),
                subject: id.into(),
                start,
                end,
                all_day,
                location: String::new(),
                organizer: String::new(),
                show_as: String::new(),
                cancelled: false,
            },
        )
    }

    #[test]
    fn weeks_start_on_monday_in_local_time() {
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        // 2026-12-02 是周三。
        let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let (monday, from, to) = week(&tz, today, 0);
        assert_eq!(monday, NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
        // 北京时间周一 0 点是前一天 16:00 UTC。
        assert_eq!(
            Utc.timestamp_opt(from, 0).unwrap().to_rfc3339(),
            "2026-11-29T16:00:00+00:00"
        );
        assert_eq!(to - from, 7 * DAY);
        assert_eq!(
            week(&tz, today, -1).0,
            NaiveDate::from_ymd_opt(2026, 11, 23).unwrap()
        );
    }

    #[test]
    fn events_fall_on_local_days_and_all_day_events_keep_their_dates() {
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let utc =
            |d: u32, h: i64| day(d).and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() + h * 3600;
        let events = vec![
            // 12 月 2 日 23:00 UTC = 北京时间 12 月 3 日 7:00。
            event("early", utc(2, 23), utc(3, 0), false),
            event("offsite", utc(3, 0), utc(5, 0), true),
            event("lunch", utc(3, 4), utc(3, 5), false),
        ];
        let ids = |d: u32| -> Vec<&str> {
            on_day(&tz, day(d), &events)
                .iter()
                .map(|(_, e)| e.id.as_str())
                .collect()
        };
        assert_eq!(ids(2), Vec::<&str>::new());
        assert_eq!(ids(3), ["offsite", "early", "lunch"]);
        assert_eq!(ids(4), ["offsite"]);
        assert_eq!(ids(5), Vec::<&str>::new());
    }
}
