//! Calendar 入口（PLAN 第 3 节）：按月显示 Outlook 和 Google 账号的日历事件，可以手动新建、修改和删除日程
//! （表单见 [`crate::calendar_edit`]）。
//! 同步时刷新的缓存覆盖本月和下个月（今天前 42 天到后 70 天）；翻到范围以外的月份时直接向 Graph 读取。
use crate::accounts::Mark;
use crate::calendar_edit::Draft;
use crate::collection::Source;
use crate::dates;
use crate::lang::tr;
use dioxus::prelude::*;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{CalendarCache, CalendarEvent, CalendarInfo, load_cache, load_choice};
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

/// 日程是否已经结束：全天事件在结束日期（不含）到来时，即最后一天过完；定时事件在结束时刻之后。
/// `now` 是当前 UTC 秒，`today` 是本地今天的日期。
fn is_past(event: &CalendarEvent, now: i64, today: Date) -> bool {
    if event.all_day {
        event.end.max(event.start + 1) <= utc_day(today)
    } else {
        event.end.max(event.start) <= now
    }
}

/// 月表格里事件条的样式：已取消、全天或普通；`tinted` 时按账户颜色标出，`past` 时淡化表示已经过去。
fn chip_class(event: &CalendarEvent, tinted: bool, past: bool) -> String {
    let mut class = String::from("calendar-chip");
    if event.cancelled {
        class.push_str(" cancelled");
    } else if event.all_day {
        class.push_str(" all-day");
    }
    if tinted {
        class.push_str(" tinted");
    }
    if past {
        class.push_str(" past");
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

/// 显示中的日历账号有两个及以上时，按各邮箱的颜色（与邮件列表一致）标出事件：来源序号 → 颜色。
/// 只有一个时不分颜色。
fn account_colors(marks: &[Mark], indices: &[usize]) -> BTreeMap<usize, &'static str> {
    if indices.len() < 2 {
        return BTreeMap::new();
    }
    indices
        .iter()
        .filter_map(|i| marks.get(*i).map(|m| (*i, m.color)))
        .collect()
}

/// 把账号颜色交给 CSS：`--cal` 用于色条，`--cal-soft` 是约 16% 不透明度的浅底，浅色和深色界面都适用。
fn tint(color: &str) -> String {
    format!("--cal: {color}; --cal-soft: {color}29")
}

/// 一个邮箱在这个月表格范围内的事件，或读取失败的原因。
type Loaded = Result<Vec<CalendarEvent>, String>;

/// 一个邮箱的读取结果：事件或错误、缓存时间、账号下的日历列表（缓存中的，可能为空）。
type MailboxLoad = (Loaded, Option<i64>, Vec<CalendarInfo>);

/// 在设置中改了要同步的日历后加一，日历页和“加入日历”的选择框随之重新读取。
pub static CHOICE_REVISION: GlobalSignal<u64> = Signal::global(|| 0);

/// 可以写入日程的一个日历：某个邮箱下的某个日历。
#[derive(Clone, PartialEq, Debug)]
pub struct Target {
    pub calendar: Calendar,
    /// 日历标识（[`CalendarInfo::id`]）；邮箱还没有同步过日历列表时为 None，写入默认日历。
    pub id: Option<String>,
    pub name: String,
}

impl Target {
    pub fn is(&self, source: usize, calendar: Option<&str>) -> bool {
        self.calendar.index == source && self.id.as_deref() == calendar
    }
}

/// 各邮箱中可以写入、且选择同步的日历（每个邮箱主日历在前）。`infos` 给出邮箱的日历列表，
/// 为空（还没有同步过）时给出默认日历。
pub fn targets_from(
    calendars: &[Calendar],
    infos: impl Fn(&Calendar) -> Vec<CalendarInfo>,
) -> Vec<Target> {
    let mut list = Vec::new();
    for c in calendars {
        let known = infos(c);
        if known.is_empty() {
            list.push(Target {
                calendar: c.clone(),
                id: None,
                name: tr("默认日历", "Default calendar").into(),
            });
            continue;
        }
        let choice = load_choice(&c.dir, c.account.address());
        list.extend(
            known
                .into_iter()
                .filter(|i| i.writable && choice.syncs(&i.id))
                .map(|i| Target {
                    calendar: c.clone(),
                    id: Some(i.id),
                    name: i.name,
                }),
        );
    }
    list
}

/// 同 [`targets_from`]，日历列表取各邮箱目录中的缓存。
pub fn targets(calendars: &[Calendar]) -> Vec<Target> {
    targets_from(calendars, |c| {
        load_cache(&c.dir, c.account.address())
            .ok()
            .flatten()
            .map(|cache| cache.calendars)
            .unwrap_or_default()
    })
}

/// 事件所在的日历；较早的缓存中没有记日历，按主日历理解。
pub fn calendar_of<'a>(
    infos: &'a [CalendarInfo],
    event: &CalendarEvent,
) -> Option<&'a CalendarInfo> {
    if event.calendar.is_empty() {
        infos.iter().find(|i| i.primary)
    } else {
        infos.iter().find(|i| i.id == event.calendar)
    }
}

/// 一个可以读写日历的邮箱：Outlook，或用 Google 登录（不是应用专用密码）的 Gmail。
#[derive(Clone, PartialEq, Debug)]
pub struct Calendar {
    /// 来源邮箱序号。
    pub index: usize,
    pub account: AccountConfig,
    pub dir: std::path::PathBuf,
}

/// 各来源邮箱中可以读写日历的那些（不论是否隐藏）。
pub fn writable(sources: &[Source]) -> Vec<Calendar> {
    sources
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
        .collect()
}

/// 读取一段时间：缓存覆盖时用缓存，否则向服务器读取（只用已保存的登录）。只含选择同步的日历。
fn load_range(calendar: &Calendar, managed: bool, from: i64, to: i64) -> MailboxLoad {
    let address = calendar.account.address();
    let cache = load_cache(&calendar.dir, address);
    let infos = match &cache {
        Ok(Some(cache)) => cache.calendars.clone(),
        _ => Vec::new(),
    };
    match cache {
        Ok(Some(cache)) if cache.covers(from, to) => {
            let choice = load_choice(&calendar.dir, address);
            return (
                Ok(cache
                    .between(from, to)
                    .filter(|e| e.calendar.is_empty() || choice.syncs(&e.calendar))
                    .cloned()
                    .collect()),
                Some(cache.fetched_at),
                infos,
            );
        }
        Err(e) => return (Err(e.to_string()), None, infos),
        _ => {}
    }
    let credentials = mail_sync::credentials::KeyringStore::for_desktop_account(managed);
    let result = calendar
        .account
        .connection(credentials, LoginMode::SavedOnly)
        .and_then(|mut c| c.calendar(&calendar.dir, from, to))
        .map(Option::unwrap_or_default)
        .map_err(|e| e.to_string());
    (result, None, infos)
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

/// 交给邮件会话执行的后台任务。
pub type Task = std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>;

/// 日历页的状态，由邮件会话持有（[`use_calendar_state`]）。
///
/// 同步可以在后台进行，日历页照常使用。同步结束后邮件视图可能整个重建（重新读取草稿、
/// 选中的邮件变了，或空邮箱第一次同步到邮件），日历页也随之重建；翻到的月份、选中的日期、
/// 已读到的日程和打开中的日程弹窗都放在这里，不会因此丢失。刷新、保存和删除的后台任务也交给
/// 会话执行（`spawn`），日历页重建时不会被中途取消。
#[derive(Clone, Copy, PartialEq)]
pub struct CalendarState {
    offset: Signal<i64>,
    /// 点选的日期，下方列出当天详情；未选或不在本月时默认今天或 1 日。
    picked: Signal<Option<Date>>,
    reload: Signal<u64>,
    /// 正在刷新。
    busy: Signal<bool>,
    refresh_errors: Signal<Vec<String>>,
    /// 最近读到的那个月（表格起点的 UTC 秒）及其中各来源邮箱的结果：来源序号 → (事件或错误, 缓存时间, 日历列表)。
    /// 同步后重新读取时先照旧显示，读完再替换，不会闪出“正在读取”。
    loaded: Signal<Option<(i64, BTreeMap<usize, MailboxLoad>)>>,
    /// 打开中的新建或修改弹窗及其中已填写的内容。
    pub(crate) editor: Signal<Option<Draft>>,
    /// 弹窗正在保存，以及保存失败的原因。
    pub(crate) saving: Signal<bool>,
    pub(crate) editor_error: Signal<Option<String>>,
    /// 等待确认删除的日程 (来源序号, 标识)，以及正在删除的那项。
    confirm_delete: Signal<Option<(usize, String)>>,
    deleting: Signal<Option<(usize, String)>>,
    action_error: Signal<Option<String>>,
    spawn: Callback<Task>,
}

impl CalendarState {
    /// 在邮件会话中执行后台任务：日历页重建时不取消，会话结束时一并结束。
    pub(crate) fn spawn(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.spawn.call(Box::pin(task));
    }

    /// 保存成功：关闭弹窗并重新读取。
    pub(crate) fn saved(&mut self) {
        self.editor.set(None);
        self.reload += 1;
    }
}

/// 在邮件会话中创建日历页的状态。
pub fn use_calendar_state() -> CalendarState {
    CalendarState {
        offset: use_signal(|| 0),
        picked: use_signal(|| None),
        reload: use_signal(|| 0),
        busy: use_signal(|| false),
        refresh_errors: use_signal(Vec::new),
        loaded: use_signal(|| None),
        editor: use_signal(|| None),
        saving: use_signal(|| false),
        editor_error: use_signal(|| None),
        confirm_delete: use_signal(|| None),
        deleting: use_signal(|| None),
        action_error: use_signal(|| None),
        // 回调在创建它的组件（邮件会话）中执行，任务也就归邮件会话所有。
        spawn: use_callback(|task: Task| {
            spawn(task);
        }),
    }
}

#[component]
pub fn CalendarView(
    sources: Vec<Source>,
    /// 各来源邮箱的颜色和简称，只有一个邮箱时为空。
    labels: Vec<crate::accounts::Mark>,
    /// 与 `sources` 一一对应：是否显示这个邮箱的日历。隐藏的邮箱在邮件和日历中都不显示。
    #[props(default)]
    shown: Vec<bool>,
    /// 每次同步后加一，重新读取缓存。
    revision: u64,
    managed: bool,
    /// 由邮件会话持有的状态，见 [`CalendarState`]。
    state: CalendarState,
    /// 邮件正在后台同步：同步也会刷新日历缓存，结束后（`revision` 加一）重新读取，此时不必再点“刷新”。
    #[props(default)]
    syncing: bool,
) -> Element {
    let calendars: Vec<Calendar> = writable(&sources)
        .into_iter()
        .filter(|c| crate::collection::is_shown(&shown, c.index))
        .collect();
    let colors = account_colors(
        &labels,
        &calendars.iter().map(|c| c.index).collect::<Vec<_>>(),
    );
    let has_password_account = sources.iter().enumerate().any(|(index, s)| {
        crate::collection::is_shown(&shown, index)
            && matches!(
                s.account,
                Some(AccountConfig::Gmail {
                    google_oauth: false,
                    ..
                })
            )
    });
    let CalendarState {
        mut offset,
        mut picked,
        mut reload,
        mut busy,
        mut refresh_errors,
        mut loaded,
        mut editor,
        mut editor_error,
        mut confirm_delete,
        mut deleting,
        mut action_error,
        ..
    } = state;
    // 本次挂载中最新的一次读取：较早发起、较晚读完的结果不覆盖它。
    let mut generation = use_signal(|| 0u64);
    // 右键菜单：对应的日程和鼠标位置。
    let mut menu = use_signal(|| None::<EventMenu>);
    let tz = TimeZone::system();
    let now = Zoned::now();
    let today = now.date();
    let now = now.timestamp().as_second();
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
        // 同步（revision）、刷新、翻页或改了要同步的日历后重新读取。
        let _ = (revision, reload(), offset(), CHOICE_REVISION());
        let Month { from, to, .. } =
            Month::new(&TimeZone::system(), Zoned::now().date(), *offset.peek());
        generation += 1;
        let current = *generation.peek();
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
            // 期间又发起了读取（翻页、同步结束或刷新）时丢弃这次的结果。
            if let Ok(result) = rx.await
                && *generation.peek() == current
            {
                loaded.set(Some((from, result)));
            }
        });
    }));
    let on_refresh = {
        let list = calendars.clone();
        move |_| {
            if busy() || syncing {
                return;
            }
            busy.set(true);
            let list = list.clone();
            state.spawn(async move {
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

    // 读到的是别的月份时（刚翻页）显示“正在读取”。
    let month_load = loaded()
        .filter(|(from, _)| *from == month.from)
        .map(|(_, result)| result);
    let mut events: Vec<(usize, CalendarEvent)> = Vec::new();
    let mut errors: Vec<String> = refresh_errors()
        .into_iter()
        .map(|e| t!("刷新失败 · {e}", "Refresh failed · {e}"))
        .collect();
    let mut fetched_at: Option<i64> = None;
    // 来源序号 → 日历列表。
    let mut infos: BTreeMap<usize, Vec<CalendarInfo>> = BTreeMap::new();
    if let Some(month_load) = &month_load {
        for (index, (result, cached, known)) in month_load {
            infos.insert(*index, known.clone());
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
    if let Some(e) = action_error() {
        errors.insert(0, e);
    }
    let title = dates::month_title(month.first);
    let detail = on_day(&tz, selected, &events);
    let targets = targets_from(&calendars, |c| {
        infos.get(&c.index).cloned().unwrap_or_default()
    });
    let can_write = !targets.is_empty();
    // 新建时默认写入哪个日历：选中日期里最先出现的邮箱的主日历，否则第一个。
    let default_target = detail
        .first()
        .and_then(|(index, _)| targets.iter().find(|t| t.calendar.index == *index))
        .or(targets.first())
        .map(|t| (t.calendar.index, t.id.clone()))
        .unwrap_or((0, None));
    let new_event = use_callback(move |date: Date| {
        action_error.set(None);
        let (source, calendar) = default_target.clone();
        editor_error.set(None);
        editor.set(Some(Draft::new(source, calendar, date, &Zoned::now())));
    });
    let mut open_editor = move |source: usize, event: &CalendarEvent| {
        menu.set(None);
        action_error.set(None);
        editor_error.set(None);
        editor.set(Some(Draft::edit(source, event, &TimeZone::system())));
    };
    let delete_list = calendars.clone();
    let delete_event = use_callback(move |(index, id): (usize, String)| {
        let Some(calendar) = delete_list.iter().find(|c| c.index == index).cloned() else {
            return;
        };
        confirm_delete.set(None);
        action_error.set(None);
        deleting.set(Some((index, id.clone())));
        state.spawn(async move {
            let result = crate::calendar_edit::delete(calendar, managed, id).await;
            deleting.set(None);
            if let Err(e) = result {
                action_error.set(Some(t!(
                    "删除日程失败：{e}",
                    "Could not delete the event: {e}"
                )));
            }
            reload += 1;
        });
    });
    rsx! {
        section { class: "calendar", aria_label: tr("日历", "Calendar"),
            onkeydown: move |e| if e.key() == Key::Named(NamedKey::Escape) && menu.peek().is_some() { e.stop_propagation(); menu.set(None); },
            header { class: "mail-header calendar-header",
                div {
                    h1 { {tr("日历", "Calendar")} }
                    div { class: "meta", "{title}" }
                }
                div { class: "calendar-nav",
                    button { class: "ghost small", onclick: move |_| { offset -= 1; picked.set(None); }, {tr("上个月", "Previous month")} }
                    button { class: "ghost small", disabled: offset() == 0, onclick: move |_| { offset.set(0); picked.set(None); }, {tr("本月", "This month")} }
                    button { class: "ghost small", onclick: move |_| { offset += 1; picked.set(None); }, {tr("下个月", "Next month")} }
                    if can_write {
                        button { class: "primary small", disabled: editor().is_some(),
                            onclick: move |_| new_event.call(selected),
                            crate::icons::Glyph { icon: crate::icons::Icon::Plus }
                            {tr("新建日程", "New event")} }
                    }
                    if !calendars.is_empty() {
                        button { class: "ghost small", disabled: busy() || syncing, onclick: on_refresh,
                            if busy() { {tr("正在刷新…", "Refreshing…")} } else if syncing { {tr("正在同步…", "Syncing…")} } else { {tr("刷新", "Refresh")} } }
                    }
                }
            }
            if editor.read().is_some() {
                crate::calendar_edit::EventEditor { state, targets: targets.clone(), labels: labels.clone(), managed }
            }
            div { class: "calendar-body",
                if has_password_account {
                    p { class: "ai-note", {tr("要查看 Gmail 日程，请在“设置 › 邮箱账号”中重新连接，选择“Google（邮箱和日历）”。", "To view Gmail events, reconnect in Settings › Mail accounts and select Google (mail and calendar).")} }
                }
                if calendars.is_empty() {
                    if !has_password_account { p { class: "search-empty", {tr("在邮箱账号设置中连接 Google 或 Outlook 以查看日程。", "Connect Google or Outlook in Mail accounts to view events.")} } }
                } else {
                    for error in errors { p { class: "send-status error", "{error}" } }
                    if month_load.is_none() {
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
                                    if date < today { class.push_str(" past"); }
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
                                                span { key: "{index}:{event.id}", class: chip_class(event, colors.contains_key(index), is_past(event, now, today)),
                                                    style: colors.get(index).map(|c| tint(c)),
                                                    title: match labels.get(*index).filter(|_| colors.contains_key(index)) {
                                                        Some(mark) => format!("{} {} · {}", span(event, date), event.subject, mark.name),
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
                        div { class: if selected == today { "calendar-day today" } else if selected < today { "calendar-day past" } else { "calendar-day" },
                            div { class: "calendar-date",
                                span { class: "calendar-weekday", {dates::weekday(selected)} }
                                span { {dates::month_day(selected)} }
                                if selected == today { span { class: "tag", {tr("今天", "Today")} } }
                                span { class: "spacer" }
                                if can_write {
                                    button { class: "ghost small", r#type: "button", onclick: move |_| new_event.call(selected),
                                        title: t!("在 {} 新建日程", "New event on {}", dates::month_day(selected)),
                                        crate::icons::Glyph { icon: crate::icons::Icon::Plus }
                                        {tr("新建", "New")} }
                                }
                            }
                            if detail.is_empty() {
                                div { class: "calendar-empty", {tr("没有安排", "No events")} }
                            }
                            for (index, event) in detail {
                                {
                                // 只读日历（例如订阅的节假日）中的日程不能修改或删除。
                                let writable = calendars.iter().any(|c| c.index == *index)
                                    && infos.get(index).and_then(|list| calendar_of(list, event)).is_none_or(|i| i.writable);
                                let mut class = String::from(match (event.cancelled, is_past(event, now, today)) {
                                    (true, _) => "calendar-event cancelled",
                                    (false, true) => "calendar-event past",
                                    (false, false) => "calendar-event",
                                });
                                if colors.contains_key(index) { class.push_str(" tinted"); }
                                if writable { class.push_str(" editable"); }
                                if menu().is_some_and(|m| m.index == *index && m.event.id == event.id) { class.push_str(" menu-open"); }
                                let (source, menu_event, key_event, click_event) = (*index, event.clone(), event.clone(), event.clone());
                                // 悬停提示：多个邮箱时给出所属邮箱，可编辑时提示双击和右键。
                                let hint = [
                                    labels.get(*index).filter(|_| colors.contains_key(index)).map(|mark| mark.address.clone()),
                                    writable.then(|| tr("双击编辑，右键查看更多操作", "Double-click to edit, right-click for more").to_string()),
                                ].into_iter().flatten().collect::<Vec<_>>().join("\n");
                                rsx! {
                                div { key: "{index}:{event.id}", class: "{class}",
                                    style: colors.get(index).map(|c| tint(c)),
                                    tabindex: if writable { "0" },
                                    title: (!hint.is_empty()).then_some(hint),
                                    oncontextmenu: move |e| {
                                        if !writable { return; }
                                        e.prevent_default();
                                        let at = e.client_coordinates();
                                        menu.set(Some(EventMenu { index: source, event: menu_event.clone(), x: at.x, y: at.y }));
                                    },
                                    ondoubleclick: move |_| if writable && deleting.peek().is_none() { open_editor(source, &click_event) },
                                    onkeydown: move |e| {
                                        if !writable || deleting.peek().is_some() { return; }
                                        match e.key() {
                                            Key::Named(NamedKey::Enter) => { e.prevent_default(); open_editor(source, &key_event); }
                                            Key::Named(NamedKey::Delete) => { e.prevent_default(); confirm_delete.set(Some((source, key_event.id.clone()))); }
                                            _ => {}
                                        }
                                    },
                                    div { class: "calendar-time", "{span(event, selected)}" }
                                    div { class: "calendar-text",
                                        div { class: "calendar-subject",
                                            "{event.subject}"
                                            if event.cancelled { span { class: "tag", {tr("已取消", "Cancelled")} } }
                                            else if is_past(event, now, today) { span { class: "tag", {tr("已结束", "Ended")} } }
                                            if let Some(tag) = show_as(&event.show_as) { span { class: "tag", "{tag}" } }
                                        }
                                        if !event.location.is_empty() { div { class: "meta", {t!("地点：{}", "Location: {}", event.location)} } }
                                        if !event.organizer.is_empty() { div { class: "meta", {t!("组织者：{}", "Organizer: {}", event.organizer)} } }
                                        if let Some(info) = infos.get(index).filter(|list| list.len() > 1).and_then(|list| calendar_of(list, event)) {
                                            div { class: "meta calendar-name",
                                                if !info.color.is_empty() { span { class: "calendar-swatch", style: format!("background:{}", info.color), aria_hidden: "true" } }
                                                {t!("日历：{}", "Calendar: {}", info.name)}
                                            }
                                        }
                                        {
                                            let key = (*index, event.id.clone());
                                            let is_deleting = deleting() == Some(key.clone());
                                            let confirming = confirm_delete() == Some(key.clone());
                                            rsx! {
                                                if confirming {
                                                    div { class: "calendar-event-actions",
                                                        span { class: "ai-note", {tr("删除这项日程？", "Delete this event?")} }
                                                        button { class: "danger-button small", r#type: "button", autofocus: true,
                                                            onclick: move |_| delete_event.call(key.clone()),
                                                            {tr("删除", "Delete")} }
                                                        button { class: "ghost small", r#type: "button", onclick: move |_| confirm_delete.set(None),
                                                            {tr("取消", "Cancel")} }
                                                    }
                                                } else if is_deleting {
                                                    div { class: "calendar-event-actions",
                                                        span { class: "ai-note", {tr("正在删除…", "Deleting…")} }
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
            if let Some(m) = menu() {
                {
                    let (source, edit_event, delete_key) = (m.index, m.event.clone(), (m.index, m.event.id.clone()));
                    rsx! {
                        div { class: "context-backdrop",
                            onclick: move |_| menu.set(None),
                            onwheel: move |_| menu.set(None),
                            oncontextmenu: move |e| { e.prevent_default(); menu.set(None); },
                        }
                        div { class: "context-menu", role: "menu", aria_label: "{m.event.subject}",
                            style: "left: min({m.x}px, calc(100vw - 172px)); top: min({m.y}px, calc(100vh - 86px));",
                            oncontextmenu: move |e| e.prevent_default(),
                            button { class: "context-item", role: "menuitem", r#type: "button", autofocus: true,
                                onclick: move |_| open_editor(source, &edit_event),
                                {tr("编辑", "Edit")} }
                            button { class: "context-item danger", role: "menuitem", r#type: "button", disabled: deleting().is_some(),
                                onclick: move |_| { menu.set(None); confirm_delete.set(Some(delete_key.clone())); },
                                {tr("删除", "Delete")} }
                        }
                    }
                }
            }
        }
    }
}

/// 日程的右键菜单。
#[derive(Clone, PartialEq)]
struct EventMenu {
    index: usize,
    event: CalendarEvent,
    x: f64,
    y: f64,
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
                calendar: String::new(),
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
    fn colors_follow_account_marks_only_with_several_calendars() {
        let mark = |color| Mark {
            name: String::new(),
            address: String::new(),
            color,
        };
        let marks = [mark("#111111"), mark("#222222"), mark("#333333")];
        assert!(account_colors(&marks, &[]).is_empty());
        assert!(account_colors(&marks, &[2]).is_empty());
        // 中间的邮箱不读日历（密码登录）或已隐藏：其余两个仍用各自的账号颜色。
        let colors = account_colors(&marks, &[0, 2]);
        assert_eq!(
            colors.into_iter().collect::<Vec<_>>(),
            [(0, "#111111"), (2, "#333333")]
        );
        // 只有一个邮箱时没有标记，也就不分颜色。
        assert!(account_colors(&[], &[0, 1]).is_empty());
        assert_eq!(tint("#2f6fde"), "--cal: #2f6fde; --cal-soft: #2f6fde29");
    }

    #[test]
    fn events_are_past_once_they_end() {
        let today = date(2026, 12, 3);
        let at = |d: i8, h: i64| utc_day(date(2026, 12, d)) + h * 3600;
        let now = at(3, 4);
        let past = |e: &(usize, CalendarEvent)| is_past(&e.1, now, today);
        // 定时事件：结束时刻已过才算过去，进行中的不算。
        assert!(past(&event("done", at(3, 1), at(3, 2), false)));
        assert!(past(&event("just ended", at(3, 3), at(3, 4), false)));
        assert!(!past(&event("ongoing", at(3, 3), at(3, 5), false)));
        assert!(!past(&event("later", at(3, 6), at(3, 7), false)));
        // 没有时长的事件在开始时刻之后算过去。
        assert!(past(&event("instant", at(3, 1), at(3, 1), false)));
        // 全天事件：最后一天过完才算过去，今天的不算。
        assert!(past(&event("yesterday", at(2, 0), at(3, 0), true)));
        assert!(!past(&event("today", at(3, 0), at(4, 0), true)));
        assert!(!past(&event("spans today", at(1, 0), at(4, 0), true)));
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
