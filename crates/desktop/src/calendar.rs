//! Calendar 入口（PLAN 第 3 节）：按月显示 Outlook 和 Google 账号的日历事件，只读。
//! 同步时刷新的缓存覆盖本月和下个月（今天前 42 天到后 70 天）；翻到范围以外的月份时直接向 Graph 读取。
use crate::collection::Source;
use crate::dates;
use crate::lang::tr;
use dioxus::prelude::*;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{CalendarCache, CalendarEvent, load_cache};
use std::collections::BTreeMap;

/// 本地某天开始时刻的 UTC 秒（夏令时跳过 0 点时取当天最早的时刻）。
fn midnight(tz: &TimeZone, date: Date) -> i64 {
    date.to_zoned(tz.clone())
        .and_then(|z| z.start_of_day())
        .map_or_else(|_| utc_day(date), |z| z.timestamp().as_second())
}

/// 全天事件以日期 00:00 UTC 表示。
fn utc_day(date: Date) -> i64 {
    date.to_zoned(TimeZone::UTC)
        .map_or(0, |z| z.timestamp().as_second())
}

/// 月视图：所在月份的 1 日、表格第一格（1 日所在周的周一）、行数和表格覆盖的 UTC 秒范围 `[from, to)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub first: Date,
    pub start: Date,
    pub weeks: i64,
    pub from: i64,
    pub to: i64,
}

impl Month {
    pub fn new(tz: &TimeZone, today: Date, offset: i64) -> Self {
        let first = today.first_of_month() + offset.months();
        let back = i64::from(first.weekday().to_monday_zero_offset());
        let start = first - back.days();
        let weeks = (back + i64::from(first.days_in_month()) + 6) / 7;
        Month {
            first,
            start,
            weeks,
            from: midnight(tz, start),
            to: midnight(tz, start + (weeks * 7).days()),
        }
    }

    pub fn contains(&self, date: Date) -> bool {
        date.year() == self.first.year() && date.month() == self.first.month()
    }
}

/// 全天事件按日期判断；定时事件按本地时区的当天范围判断。
pub fn on_day<'a>(
    tz: &TimeZone,
    date: Date,
    events: &'a [(usize, CalendarEvent)],
) -> Vec<&'a (usize, CalendarEvent)> {
    let (from, to) = (midnight(tz, date), midnight(tz, date + 1.day()));
    let day = utc_day(date);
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

fn local(ts: i64) -> Zoned {
    Timestamp::from_second(ts)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::system())
}

/// 定时事件的时间段；跨天时写明日期。
fn span(event: &CalendarEvent, date: Date) -> String {
    if event.all_day {
        return tr("全天", "All day").into();
    }
    let part = |t: Zoned| {
        if t.date() == date {
            t.strftime("%H:%M").to_string()
        } else {
            dates::month_day_time(&t)
        }
    };
    format!("{}–{}", part(local(event.start)), part(local(event.end)))
}

/// 月表格里事件前的简短时间：全天、当天开始的时刻，或从前一天延续。
fn short_time(event: &CalendarEvent, date: Date) -> String {
    if event.all_day {
        tr("全天", "All day").into()
    } else {
        let start = local(event.start);
        if start.date() == date {
            start.strftime("%H:%M").to_string()
        } else {
            tr("续", "cont.").into()
        }
    }
}

/// 月表格里事件条的样式：已取消、全天或普通；`tinted` 时按账户颜色标出。
fn chip_class(event: &CalendarEvent, tinted: bool) -> String {
    let mut class = String::from("calendar-chip");
    if event.cancelled {
        class.push_str(" cancelled");
    } else if event.all_day {
        class.push_str(" all-day");
    }
    if tinted {
        class.push_str(" tinted");
    }
    class
}

/// 每格最多列出的事件数，其余显示为“还有 N 项”。
const CELL_EVENTS: usize = 3;

fn show_as(value: &str) -> Option<&'static str> {
    match value {
        "tentative" => Some(tr("暂定", "Tentative")),
        "oof" => Some(tr("外出", "Away")),
        "free" => Some(tr("空闲", "Free")),
        "workingElsewhere" => Some(tr("在别处办公", "Working elsewhere")),
        _ => None,
    }
}

/// 账户颜色的数量（`style.css` 里的 `--account-0` 到 `--account-5`），更多账户时循环使用。
const ACCOUNT_COLORS: usize = 6;

/// 有多个日历账户时，按账户顺序给每个来源分配颜色编号：来源序号 → 颜色编号。只有一个时不分颜色。
fn account_colors(indices: &[usize]) -> BTreeMap<usize, usize> {
    if indices.len() < 2 {
        return BTreeMap::new();
    }
    indices
        .iter()
        .enumerate()
        .map(|(slot, index)| (*index, slot % ACCOUNT_COLORS))
        .collect()
}

/// 把颜色编号交给 CSS 的内联样式。
fn tint(color: usize) -> String {
    format!("--cal: var(--account-{color}); --cal-soft: var(--account-{color}-soft)")
}

/// 一个邮箱在这个月表格范围内的事件，或读取失败的原因。
type Loaded = Result<Vec<CalendarEvent>, String>;

#[derive(Clone, PartialEq)]
struct Calendar {
    index: usize,
    account: AccountConfig,
    dir: std::path::PathBuf,
}

/// 读取一段时间：缓存覆盖时用缓存，否则向服务器读取（只用已保存的登录）。
fn load_range(calendar: &Calendar, managed: bool, from: i64, to: i64) -> (Loaded, Option<i64>) {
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
            (
                Some(
                    account @ (AccountConfig::Outlook { .. }
                    | AccountConfig::Gmail {
                        google_oauth: true, ..
                    }),
                ),
                Some(dir),
            ) => Some(Calendar {
                index,
                account: account.clone(),
                dir: dir.clone(),
            }),
            _ => None,
        })
        .collect();
    let colors = account_colors(&calendars.iter().map(|c| c.index).collect::<Vec<_>>());
    let has_password_account = sources.iter().any(|s| {
        matches!(
            s.account,
            Some(AccountConfig::Gmail {
                google_oauth: false,
                ..
            })
        )
    });
    let mut offset = use_signal(|| 0i64);
    // 点选的日期，下方列出当天详情；未选或不在本月时默认今天或 1 日。
    let mut picked = use_signal(|| None::<Date>);
    let mut reload = use_signal(|| 0u64);
    let mut busy = use_signal(|| false);
    let mut refresh_errors = use_signal(Vec::<String>::new);
    // 来源序号 → (这个月的事件或错误, 缓存时间)。
    let mut loaded = use_signal(|| None::<BTreeMap<usize, (Loaded, Option<i64>)>>);
    let tz = TimeZone::system();
    let today = Zoned::now().date();
    let month = Month::new(&tz, today, offset());
    let selected = picked()
        .filter(|d| month.contains(*d))
        .unwrap_or(if month.contains(today) {
            today
        } else {
            month.first
        });
    let calendars_key = calendars.clone();
    use_effect(use_reactive!(|(revision, calendars_key)| {
        // 同步（revision）、刷新或翻页后重新读取。
        let _ = (revision, reload(), offset());
        let Month { from, to, .. } =
            Month::new(&TimeZone::system(), Zoned::now().date(), *offset.peek());
        loaded.set(None);
        let list = calendars_key.clone();
        spawn(async move {
            let (tx, rx) = futures_channel::oneshot::channel();
            std::thread::spawn(move || {
                let result: BTreeMap<_, _> = list
                    .iter()
                    .map(|c| (c.index, load_range(c, managed, from, to)))
                    .collect();
                let _ = tx.send(result);
            });
            if let Ok(result) = rx.await {
                // 期间又翻了一个月时丢弃旧结果。
                if Month::new(&TimeZone::system(), Zoned::now().date(), *offset.peek()).from == from
                {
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
                refresh_errors.set(rx.await.unwrap_or_else(|_| {
                    vec![
                        tr(
                            "刷新日历的后台任务意外结束",
                            "Refreshing the calendar stopped unexpectedly",
                        )
                        .into(),
                    ]
                }));
                busy.set(false);
                reload += 1;
            });
        }
    };

    let state = loaded();
    let mut events: Vec<(usize, CalendarEvent)> = Vec::new();
    let mut errors: Vec<String> = refresh_errors()
        .into_iter()
        .map(|e| t!("刷新失败 · {e}", "Refresh failed · {e}"))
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
    let title = dates::month_title(month.first);
    let detail = on_day(&tz, selected, &events);
    rsx! {
        section { class: "calendar", aria_label: tr("日历", "Calendar"),
            header { class: "mail-header calendar-header",
                div {
                    h1 { {tr("日历", "Calendar")} }
                    div { class: "meta", "{title}" }
                }
                div { class: "calendar-nav",
                    button { class: "ghost small", onclick: move |_| { offset -= 1; picked.set(None); }, {tr("上个月", "Previous month")} }
                    button { class: "ghost small", disabled: offset() == 0, onclick: move |_| { offset.set(0); picked.set(None); }, {tr("本月", "This month")} }
                    button { class: "ghost small", onclick: move |_| { offset += 1; picked.set(None); }, {tr("下个月", "Next month")} }
                    if !calendars.is_empty() {
                        button { class: "ghost small", disabled: busy(), onclick: on_refresh,
                            if busy() { {tr("正在刷新…", "Refreshing…")} } else { {tr("刷新", "Refresh")} } }
                    }
                }
            }
            div { class: "calendar-body",
                if has_password_account {
                    p { class: "ai-note", {tr("要查看 Gmail 日程，请在“设置 › 邮箱账号”中重新连接，选择“Google（邮箱和日历）”。", "To view Gmail events, reconnect in Settings › Mail accounts and select Google (mail and calendar).")} }
                }
                if calendars.is_empty() {
                    if !has_password_account { p { class: "search-empty", {tr("在邮箱账号设置中连接 Google 或 Outlook 以查看日程。", "Connect Google or Outlook in Mail accounts to view events.")} } }
                } else {
                    if !colors.is_empty() {
                        div { class: "calendar-legend", aria_label: tr("账户颜色", "Account colors"),
                            for calendar in calendars.iter() {
                                span { key: "{calendar.index}", class: "calendar-legend-item",
                                    span { class: "calendar-dot", style: colors.get(&calendar.index).map(|n| tint(*n)), aria_hidden: "true" }
                                    {labels.get(calendar.index).cloned().unwrap_or_else(|| calendar.account.address().to_owned())}
                                }
                            }
                        }
                    }
                    for error in errors { p { class: "send-status error", "{error}" } }
                    if state.is_none() {
                        p { class: "ai-note", {tr("正在读取日程……", "Loading events…")} }
                    } else {
                        if let Some(at) = fetched_at { p { class: "ai-note", {t!("日程更新于 {}", "Calendar updated {}", dates::month_day_time(&local(at)))} } }
                        div { class: "calendar-month", role: "grid", aria_label: "{title}",
                            for name in (0..7).map(dates::weekday_name) {
                                div { key: "{name}", class: "calendar-weekday", role: "columnheader", "{name}" }
                            }
                            for n in 0..month.weeks * 7 {
                                {
                                    let date = month.start + n.days();
                                    let list = on_day(&tz, date, &events);
                                    let more = list.len().saturating_sub(CELL_EVENTS);
                                    let mut class = String::from("calendar-cell");
                                    if !month.contains(date) { class.push_str(" outside"); }
                                    if date == today { class.push_str(" today"); }
                                    if date == selected { class.push_str(" selected"); }
                                    let label = t!("{}，{} 项安排", "{}, {} events", dates::month_day(date), list.len());
                                    rsx! {
                                        button { key: "{date}", class: "{class}", role: "gridcell", aria_label: "{label}", aria_selected: date == selected,
                                            onclick: move |_| {
                                                if !month.contains(date) {
                                                    offset += if date < month.first { -1 } else { 1 };
                                                }
                                                picked.set(Some(date));
                                            },
                                            span { class: "calendar-day-number", "{date.day()}" }
                                            for (index, event) in list.iter().take(CELL_EVENTS) {
                                                span { key: "{index}:{event.id}", class: chip_class(event, colors.contains_key(index)),
                                                    style: colors.get(index).map(|n| tint(*n)),
                                                    title: match labels.get(*index).filter(|_| colors.contains_key(index)) {
                                                        Some(label) => format!("{} {} · {label}", span(event, date), event.subject),
                                                        None => format!("{} {}", span(event, date), event.subject),
                                                    },
                                                    if !event.all_day { span { class: "calendar-chip-time", "{short_time(event, date)}" } }
                                                    "{event.subject}"
                                                }
                                            }
                                            if more > 0 { span { class: "calendar-more", {t!("还有 {more} 项", "{more} more")} } }
                                        }
                                    }
                                }
                            }
                        }
                        div { class: if selected == today { "calendar-day today" } else { "calendar-day" },
                            div { class: "calendar-date",
                                span { class: "calendar-weekday", {dates::weekday(selected)} }
                                span { {dates::month_day(selected)} }
                                if selected == today { span { class: "tag", {tr("今天", "Today")} } }
                            }
                            if detail.is_empty() {
                                div { class: "calendar-empty", {tr("没有安排", "No events")} }
                            }
                            for (index, event) in detail {
                                div { key: "{index}:{event.id}", class: if event.cancelled { "calendar-event cancelled" } else { "calendar-event" },
                                    div { class: "calendar-time", "{span(event, selected)}" }
                                    div { class: "calendar-text",
                                        div { class: "calendar-subject",
                                            "{event.subject}"
                                            if event.cancelled { span { class: "tag", {tr("已取消", "Cancelled")} } }
                                            if let Some(tag) = show_as(&event.show_as) { span { class: "tag", "{tag}" } }
                                        }
                                        if !event.location.is_empty() { div { class: "meta", {t!("地点：{}", "Location: {}", event.location)} } }
                                        if !event.organizer.is_empty() { div { class: "meta", {t!("组织者：{}", "Organizer: {}", event.organizer)} } }
                                        if let Some(label) = labels.get(*index) {
                                            div { class: "ai-note calendar-account",
                                                if let Some(n) = colors.get(index) { span { class: "calendar-dot", style: tint(*n), aria_hidden: "true" } }
                                                "{label}"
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
    use jiff::civil::date;
    use jiff::tz;

    const DAY: i64 = 86_400;

    fn beijing() -> TimeZone {
        TimeZone::fixed(tz::offset(8))
    }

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
    fn months_fill_whole_weeks_from_monday_in_local_time() {
        // 2026-12-02 是周三；12 月 1 日是周二。
        let today = date(2026, 12, 2);
        let m = Month::new(&beijing(), today, 0);
        assert_eq!(
            (m.first, m.start, m.weeks),
            (date(2026, 12, 1), date(2026, 11, 30), 5)
        );
        // 北京时间周一 0 点是前一天 16:00 UTC。
        assert_eq!(
            Timestamp::from_second(m.from).unwrap().to_string(),
            "2026-11-29T16:00:00Z"
        );
        assert_eq!(m.to - m.from, 35 * DAY);
        assert!(m.contains(date(2026, 12, 31)) && !m.contains(date(2026, 11, 30)));
        // 2027 年 2 月 1 日是周一，正好四周；2026 年 8 月 1 日是周六，要六行。
        let feb = Month::new(&beijing(), today, 2);
        assert_eq!(
            (feb.first, feb.start, feb.weeks),
            (date(2027, 2, 1), date(2027, 2, 1), 4)
        );
        let aug = Month::new(&beijing(), date(2026, 8, 31), 0);
        assert_eq!((aug.start, aug.weeks), (date(2026, 7, 27), 6));
        assert_eq!(Month::new(&beijing(), today, -1).first, date(2026, 11, 1));
        // 31 日翻到下个月不会越过 30 天的月份。
        assert_eq!(
            Month::new(&beijing(), date(2026, 10, 31), 1).first,
            date(2026, 11, 1)
        );
        // 夏令时开始的那个表格少一小时。
        let amsterdam = TimeZone::get("Europe/Amsterdam").unwrap();
        let m = Month::new(&amsterdam, date(2026, 3, 25), 0);
        assert_eq!(m.to - m.from, m.weeks * 7 * DAY - 3600);
    }

    #[test]
    fn colors_only_when_several_calendar_accounts_and_wrap_around() {
        assert!(account_colors(&[]).is_empty());
        assert!(account_colors(&[3]).is_empty());
        // 来源序号可以不连续（中间是不读日历的密码登录邮箱），颜色仍按顺序紧凑分配。
        let colors = account_colors(&[0, 2, 5]);
        assert_eq!(
            colors.into_iter().collect::<Vec<_>>(),
            [(0, 0), (2, 1), (5, 2)]
        );
        let many: Vec<usize> = (0..8).collect();
        assert_eq!(account_colors(&many)[&6], 0);
        assert_eq!(account_colors(&many)[&7], 1);
    }

    #[test]
    fn events_fall_on_local_days_and_all_day_events_keep_their_dates() {
        let tz = beijing();
        let day = |d: i8| date(2026, 12, d);
        let utc = |d: i8, h: i64| utc_day(day(d)) + h * 3600;
        let events = vec![
            // 12 月 2 日 23:00 UTC = 北京时间 12 月 3 日 7:00。
            event("early", utc(2, 23), utc(3, 0), false),
            event("offsite", utc(3, 0), utc(5, 0), true),
            event("lunch", utc(3, 4), utc(3, 5), false),
        ];
        let ids = |d: i8| -> Vec<&str> {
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
