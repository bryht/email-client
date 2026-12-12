//! 在日历页手动新建、修改日程：表单内容、换算为 UTC 时间，以及写入账号日历的弹窗。
//! 删除见 [`delete`]。写入后更新邮箱目录中的日历缓存，日历页重新读取即可看到。
use crate::accounts::Mark;
use crate::calendar::{Calendar, CalendarState, Target};
use crate::lang::tr;
use dioxus::prelude::*;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{CalendarEvent, NewEvent};

const DAY: i64 = 86_400;

/// 弹窗中的表单。日期为 `YYYY-MM-DD`，时间为 `HH:MM`（本地时间），与 `<input type="date|time">` 的值一致。
/// 全天日程的结束日期包含当天。
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// 修改已有日程时为它的标识；新建时为 None。
    pub editing: Option<String>,
    /// 写入哪个邮箱（来源序号）的哪个日历（None 为默认日历）。修改时不能换日历。
    pub source: usize,
    pub calendar: Option<String>,
    pub subject: String,
    pub all_day: bool,
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
    pub location: String,
    /// 新建时写入的备注；修改时不显示，也不改动原有备注。
    pub notes: String,
}

fn ymd(date: Date) -> String {
    date.strftime("%Y-%m-%d").to_string()
}

fn hm(time: Time) -> String {
    time.strftime("%H:%M").to_string()
}

/// UTC 秒所在的 UTC 日期（全天日程以日期 00:00 UTC 表示）。
fn utc_date(ts: i64) -> Date {
    Timestamp::from_second(ts)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::UTC)
        .date()
}

fn utc_day(date: Date) -> Option<i64> {
    Some(date.to_zoned(TimeZone::UTC).ok()?.timestamp().as_second())
}

impl Draft {
    /// 在 `date` 新建一项一小时的日程：今天从下一个整点开始，其他日子从 9:00 开始。
    pub fn new(source: usize, calendar: Option<String>, date: Date, now: &Zoned) -> Self {
        let hour = if date == now.date() {
            (now.hour() + 1).min(23)
        } else {
            9
        };
        let start = date.at(hour, 0, 0, 0);
        let end = start.checked_add(1.hour()).unwrap_or(start);
        Draft {
            editing: None,
            source,
            calendar,
            subject: String::new(),
            all_day: false,
            start_date: ymd(start.date()),
            start_time: hm(start.time()),
            end_date: ymd(end.date()),
            end_time: hm(end.time()),
            location: String::new(),
            notes: String::new(),
        }
    }

    /// 修改已有日程：定时日程换成本地时间；全天日程按日期，结束日期取最后一天。
    pub fn edit(source: usize, event: &CalendarEvent, tz: &TimeZone) -> Self {
        let local = |ts: i64| {
            Timestamp::from_second(ts)
                .unwrap_or(Timestamp::UNIX_EPOCH)
                .to_zoned(tz.clone())
        };
        let (start_date, start_time, end_date, end_time) = if event.all_day {
            let last = utc_date((event.end - DAY).max(event.start));
            (
                ymd(utc_date(event.start)),
                "09:00".to_owned(),
                ymd(last),
                "10:00".to_owned(),
            )
        } else {
            let (s, e) = (local(event.start), local(event.end.max(event.start)));
            (ymd(s.date()), hm(s.time()), ymd(e.date()), hm(e.time()))
        };
        Draft {
            editing: Some(event.id.clone()),
            source,
            calendar: (!event.calendar.is_empty()).then(|| event.calendar.clone()),
            subject: event.subject.clone(),
            all_day: event.all_day,
            start_date,
            start_time,
            end_date,
            end_time,
            location: event.location.clone(),
            notes: String::new(),
        }
    }

    /// 改开始日期时，结束日期保持原来的间隔（不早于开始日期）。
    pub fn set_start_date(&mut self, value: String) {
        self.set_start_date_from(self.start_date.parse().ok(), value);
    }

    fn set_start_date_from(&mut self, previous: Option<Date>, value: String) {
        if let (Some(old), Ok(new), Ok(end)) = (
            previous,
            value.parse::<Date>(),
            self.end_date.parse::<Date>(),
        ) && let Ok(span) = old.until(end)
            && let Ok(moved) = new.checked_add(span)
        {
            self.end_date = ymd(moved.max(new));
        }
        self.start_date = value;
    }

    /// 换算为写入日历的日程。`tz` 为本机时区。
    pub fn to_event(&self, tz: &TimeZone) -> Result<NewEvent, String> {
        let subject = self.subject.trim();
        if subject.is_empty() {
            return Err(tr("请填写标题。", "Enter a title.").into());
        }
        let bad_date = || tr("请填写有效的日期。", "Enter a valid date.").to_string();
        let first: Date = self.start_date.parse().map_err(|_| bad_date())?;
        let last: Date = if self.end_date.trim().is_empty() {
            first
        } else {
            self.end_date.parse().map_err(|_| bad_date())?
        };
        let (start, end) = if self.all_day {
            if last < first {
                return Err(tr(
                    "结束日期不能早于开始日期。",
                    "The end date can't be before the start date.",
                )
                .into());
            }
            (
                utc_day(first).ok_or_else(bad_date)?,
                utc_day(last).ok_or_else(bad_date)? + DAY,
            )
        } else {
            let bad_time = || tr("请填写有效的时间。", "Enter a valid time.").to_string();
            let at = |date: Date, time: &str| -> Result<i64, String> {
                let time: Time = time.trim().parse().map_err(|_| bad_time())?;
                DateTime::from_parts(date, time)
                    .to_zoned(tz.clone())
                    .map(|z| z.timestamp().as_second())
                    .map_err(|_| bad_time())
            };
            let start = at(first, &self.start_time)?;
            let end = at(last, &self.end_time)?;
            if end <= start {
                return Err(tr(
                    "结束时间须晚于开始时间。",
                    "The end time must be after the start time.",
                )
                .into());
            }
            (start, end)
        };
        Ok(NewEvent {
            uid: format!("{}@parley", uuid::Uuid::new_v4().simple()),
            subject: subject.to_owned(),
            start,
            end,
            all_day: self.all_day,
            location: self.location.trim().to_owned(),
            description: self.notes.trim().to_owned(),
        })
    }
}

/// 日历的名称，例如 “工作 · lin@example.com（Outlook）”。
pub fn calendar_label(calendar: &Calendar, marks: &[Mark]) -> String {
    let provider = match calendar.account {
        AccountConfig::Outlook { .. } => "Outlook",
        _ => "Google",
    };
    let name = marks
        .get(calendar.index)
        .map(|m| m.name.trim())
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(calendar.account.address()));
    let address = calendar.account.address();
    match name {
        Some(name) => t!(
            "{name} · {address}（{provider}）",
            "{name} · {address} ({provider})"
        ),
        None => t!("{address}（{provider}）", "{address} ({provider})"),
    }
}

/// 选择框中的一组：来源邮箱序号、邮箱名称，以及其中各日历在 `targets` 中的位置和名称。
type PickerGroup = (usize, String, Vec<(usize, String)>);

/// 选择写入哪个日历：按邮箱分组列出各个日历。`selected` 为 `targets` 中的位置。
#[component]
pub fn CalendarPicker(
    targets: Vec<Target>,
    labels: Vec<Mark>,
    selected: Option<usize>,
    #[props(default)] disabled: bool,
    #[props(default)] id: Option<String>,
    #[props(default)] aria_label: Option<String>,
    on_pick: EventHandler<usize>,
) -> Element {
    // 按邮箱分组，保持原来的顺序：(来源序号, 邮箱名称, [(位置, 日历名称)])。
    let mut groups: Vec<PickerGroup> = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        match groups
            .iter_mut()
            .find(|(source, _, _)| *source == t.calendar.index)
        {
            Some((_, _, items)) => items.push((i, t.name.clone())),
            None => groups.push((
                t.calendar.index,
                calendar_label(&t.calendar, &labels),
                vec![(i, t.name.clone())],
            )),
        }
    }
    let single = groups.len() == 1;
    if !crate::platform::WEBVIEW {
        return rsx! {
            crate::platform::NativeSelect {
                label: tr("选择日历", "Choose a calendar"), disabled,
                selected: selected.map(|i| i.to_string()).unwrap_or_default(),
                options: groups.into_iter().flat_map(|(_, label, items)| {
                    items.into_iter().map(move |(i, name)| (i.to_string(), format!("{name} · {label}")))
                }).collect(),
                on_select: move |value: String| if let Ok(i) = value.parse() { on_pick.call(i); },
            }
        };
    }
    rsx! {
        select { id, aria_label, disabled,
            onchange: move |e| if let Ok(i) = e.value().parse::<usize>() { on_pick.call(i) },
            for (source, label, items) in groups {
                if single {
                    for (i, name) in items {
                        option { key: "{i}", value: "{i}", selected: Some(i) == selected, "{name} · {label}" }
                    }
                } else {
                    optgroup { key: "{source}", label: "{label}",
                        for (i, name) in items {
                            option { key: "{i}", value: "{i}", selected: Some(i) == selected, "{name}" }
                        }
                    }
                }
            }
        }
    }
}

/// 在后台线程中打开账号连接并执行 `f`（可能需要登录，所以允许弹出登录窗口）。
pub async fn with_connection<T: Send + 'static>(
    calendar: Calendar,
    managed: bool,
    f: impl FnOnce(
        &mut mail_sync::account::SyncConnection<'_>,
        &std::path::Path,
    ) -> Result<T, mail_sync::SyncError>
    + Send
    + 'static,
) -> Result<T, String> {
    let (tx, rx) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let credentials = mail_sync::credentials::KeyringStore::for_desktop_account(managed);
        let result = calendar
            .account
            .connection(credentials, LoginMode::Interactive)
            .and_then(|mut c| f(&mut c, &calendar.dir))
            .map_err(|e| e.to_string());
        let _ = tx.send(result);
    });
    rx.await.unwrap_or_else(|_| {
        Err(tr(
            "日历的后台任务意外结束",
            "The calendar task stopped unexpectedly",
        )
        .into())
    })
}

/// 从账号日历中删除一项日程。
pub async fn delete(calendar: Calendar, managed: bool, id: String) -> Result<(), String> {
    with_connection(calendar, managed, move |c, dir| c.delete_event(dir, &id)).await
}

#[derive(Clone, Copy, PartialEq)]
enum FieldKind {
    Date,
    Time,
}

#[component]
fn DateTimeField(
    value: String,
    label: &'static str,
    kind: FieldKind,
    disabled: bool,
    #[props(default)] revision: u64,
    on_value: EventHandler<String>,
) -> Element {
    #[cfg(feature = "webview")]
    {
        let _ = revision;
        let input_type = match kind {
            FieldKind::Date => "date",
            FieldKind::Time => "time",
        };
        return rsx! {
            input { r#type: input_type, required: true, disabled, aria_label: label, value,
                oninput: move |event| on_value.call(event.value()), }
        };
    }
    // Blitz 没有日期、时间输入框，用带月历和方向键调整的文本框代替。
    #[cfg(not(feature = "webview"))]
    rsx! {
        crate::platform::NativeDateTime { value, label, time: kind == FieldKind::Time, disabled, revision, on_value }
    }
}

/// 新建或修改日程的弹窗（`state.editor` 为 Some 时显示）。表单内容、保存状态和保存任务都在
/// 日历页的状态中：同步结束后日历页重建时，已填写的内容和正在进行的保存不会丢失。
#[component]
pub fn EventEditor(
    state: CalendarState,
    /// 可以写入的日历（各邮箱中选择同步的）。
    targets: Vec<Target>,
    labels: Vec<Mark>,
    managed: bool,
) -> Element {
    // 文字框不受控（`initial_value`），输入时只写回表单，避免重绘时吞掉正在输入的字；
    // 日期和时间受控，改开始日期时结束日期随之移动。
    let mut form = state.editor;
    let mut busy = state.saving;
    let mut error = state.editor_error;
    // 文字框的初始内容：打开时（或日历页重建时）表单中已有的内容。
    let draft = use_hook(|| form.peek().clone());
    let mut prior_date = use_signal(|| {
        draft
            .as_ref()
            .and_then(|d| d.start_date.parse::<Date>().ok())
    });
    let mut end_revision = use_signal(|| 0u64);
    let list = targets.clone();
    let save = use_callback(move |()| {
        let mut state = state;
        if busy() {
            return;
        }
        let Some(draft) = form() else {
            return;
        };
        let editing = draft.editing.is_some();
        let event = match draft.to_event(&TimeZone::system()) {
            Ok(event) => event,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        // 修改时只需要邮箱；新建时须是可以写入的日历。
        let found = if editing {
            list.iter().find(|t| t.calendar.index == draft.source)
        } else {
            list.iter()
                .find(|t| t.is(draft.source, draft.calendar.as_deref()))
        };
        let Some(calendar) = found.map(|t| t.calendar.clone()) else {
            error.set(Some(
                tr("请选择要写入的日历。", "Choose a calendar.").into(),
            ));
            return;
        };
        busy.set(true);
        error.set(None);
        state.spawn(async move {
            let result = with_connection(calendar, managed, move |c, dir| match &draft.editing {
                Some(id) => c.update_event(dir, id, &event).map(|_| ()),
                None => c
                    .add_event(dir, draft.calendar.as_deref(), &event)
                    .and_then(|created| {
                        created.map(|_| ()).ok_or_else(|| {
                            mail_sync::SyncError::Auth(
                                tr(
                                    "这个邮箱不能直接写入日历",
                                    "This mailbox can't write to its calendar",
                                )
                                .into(),
                            )
                        })
                    }),
            })
            .await;
            busy.set(false);
            match result {
                Ok(()) => state.saved(),
                Err(e) => error.set(Some(if editing {
                    t!("保存失败：{e}", "Could not save: {e}")
                } else {
                    t!("新建日程失败：{e}", "Could not create the event: {e}")
                })),
            }
        });
    });
    let (Some(draft), Some(current)) = (draft, form()) else {
        return rsx! {};
    };
    // 改动表单中的一项（弹窗已关闭时不做什么）。
    let mut edit = move |change: &dyn Fn(&mut Draft)| {
        if let Some(form) = form.write().as_mut() {
            change(form);
        }
    };
    let mut close = move || {
        if !busy() {
            form.set(None);
        }
    };
    let editing = current.editing.is_some();
    let picker_targets = targets.clone();
    let title = if editing {
        tr("修改日程", "Edit event")
    } else {
        tr("新建日程", "New event")
    };
    let move_start = move |value: String| {
        if crate::platform::WEBVIEW {
            edit(&|f| f.set_start_date(value.clone()));
        } else {
            let previous = *prior_date.peek();
            if let Ok(date) = value.parse() {
                prior_date.set(Some(date));
            }
            let mut moved = false;
            if let Some(draft) = form.write().as_mut() {
                let old_end = draft.end_date.clone();
                draft.set_start_date_from(previous, value);
                moved = draft.end_date != old_end;
            }
            if moved {
                end_revision += 1;
            }
        }
    };
    rsx! {
        div { class: "account-backdrop",
            onclick: move |_| close(),
            form { class: "event-editor", role: "dialog", "aria-modal": "true", "aria-labelledby": "event-editor-title",
                onclick: move |e| e.stop_propagation(),
                onkeydown: move |e| if e.key() == Key::Named(NamedKey::Escape) { close() },
                onsubmit: move |_| save.call(()),
                h2 { id: "event-editor-title", "{title}" }
                label { class: "event-field",
                    span { {tr("日历", "Calendar")} }
                    if editing {
                        // 修改时不能换日历，只显示所在的日历。
                        span { class: "event-calendar-fixed",
                            {targets.iter().find(|t| t.is(current.source, current.calendar.as_deref()))
                                .map(|t| format!("{} · {}", t.name, calendar_label(&t.calendar, &labels)))
                                .or_else(|| targets.iter().find(|t| t.calendar.index == current.source).map(|t| calendar_label(&t.calendar, &labels)))
                                .unwrap_or_default()}
                        }
                    } else {
                        CalendarPicker { targets: targets.clone(), labels: labels.clone(),
                            selected: targets.iter().position(|t| t.is(current.source, current.calendar.as_deref())),
                            disabled: busy() || targets.len() < 2,
                            on_pick: move |i: usize| if let Some(t) = picker_targets.get(i) {
                                edit(&|f| {
                                    f.source = t.calendar.index;
                                    f.calendar = t.id.clone();
                                });
                            },
                        }
                    }
                }
                label { class: "event-field",
                    span { {tr("标题", "Title")} }
                    input { r#type: "text", autofocus: true, disabled: busy(),
                        placeholder: tr("例如：项目例会", "e.g. Project check-in"),
                        oninput: move |e| edit(&|f| f.subject = e.value()),
                        ..crate::platform::initial_field(&draft.subject), }
                }
                label { class: "ai-note event-all-day",
                    input { r#type: "checkbox", checked: current.all_day, disabled: busy(),
                        oninput: move |e| if !crate::platform::WEBVIEW { edit(&|f| f.all_day = e.checked()); },
                        onchange: move |e| if crate::platform::WEBVIEW { edit(&|f| f.all_day = e.checked()); }, }
                    {tr("全天", "All day")}
                }
                div { class: "event-times",
                    div { class: "event-field",
                        span { {tr("开始", "Starts")} }
                        div { class: "event-when-inputs",
                            DateTimeField { value: current.start_date.clone(), label: tr("开始日期", "Start date"), kind: FieldKind::Date,
                                disabled: busy(), on_value: move_start, }
                            if !current.all_day {
                                DateTimeField { value: current.start_time.clone(), label: tr("开始时间", "Start time"), kind: FieldKind::Time,
                                    disabled: busy(), on_value: move |value: String| edit(&|f| f.start_time = value.clone()), }
                            }
                        }
                    }
                    div { class: "event-field",
                        span { {tr("结束", "Ends")} }
                        div { class: "event-when-inputs",
                            DateTimeField { value: current.end_date.clone(), label: tr("结束日期", "End date"), kind: FieldKind::Date, revision: end_revision(),
                                disabled: busy(), on_value: move |value: String| edit(&|f| f.end_date = value.clone()), }
                            if !current.all_day {
                                DateTimeField { value: current.end_time.clone(), label: tr("结束时间", "End time"), kind: FieldKind::Time,
                                    disabled: busy(), on_value: move |value: String| edit(&|f| f.end_time = value.clone()), }
                            }
                        }
                    }
                }
                label { class: "event-field",
                    span { {tr("地点", "Location")} }
                    input { r#type: "text", disabled: busy(),
                        oninput: move |e| edit(&|f| f.location = e.value()),
                        ..crate::platform::initial_field(&draft.location), }
                }
                if !editing {
                    label { class: "event-field",
                        span { {tr("备注", "Notes")} }
                        if crate::platform::WEBVIEW {
                            textarea { rows: 3, disabled: busy(), initial_value: "{draft.notes}",
                                oninput: move |e| edit(&|f| f.notes = e.value()) }
                        } else {
                            textarea { rows: 3, disabled: busy(), oninput: move |e| edit(&|f| f.notes = e.value()), "{draft.notes}" }
                        }
                    }
                }
                if let Some(e) = error() { div { class: "send-status error", role: "alert", "{e}" } }
                div { class: "dialog-actions",
                    button { class: "ghost", r#type: "button", disabled: busy(), onclick: move |_| close(),
                        {tr("取消", "Cancel")} }
                    button { class: "primary", r#type: if crate::platform::WEBVIEW { "submit" } else { "button" }, disabled: busy(),
                        onclick: move |_| if !crate::platform::WEBVIEW { save.call(()); },
                        if busy() { {tr("正在保存…", "Saving…")} } else if editing { {tr("保存", "Save")} } else { {tr("新建", "Create")} } }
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

    fn beijing() -> TimeZone {
        TimeZone::fixed(tz::offset(8))
    }

    #[test]
    fn new_drafts_start_at_the_next_hour_today_and_nine_otherwise() {
        let now = date(2026, 12, 6)
            .at(14, 20, 0, 0)
            .to_zoned(beijing())
            .unwrap();
        let today = Draft::new(1, None, now.date(), &now);
        assert_eq!(
            (today.start_time.as_str(), today.end_time.as_str()),
            ("15:00", "16:00")
        );
        let later = Draft::new(1, None, date(2026, 12, 9), &now);
        assert_eq!(later.start_date, "2026-12-09");
        assert_eq!(
            (later.start_time.as_str(), later.end_time.as_str()),
            ("09:00", "10:00")
        );
        // 23 点以后新建，结束在第二天。
        let late = date(2026, 12, 6)
            .at(23, 30, 0, 0)
            .to_zoned(beijing())
            .unwrap();
        let d = Draft::new(0, None, late.date(), &late);
        assert_eq!(
            (d.start_time.as_str(), d.end_date.as_str()),
            ("23:00", "2026-12-07")
        );
    }

    #[test]
    fn timed_drafts_convert_local_time_to_utc() {
        let now = date(2026, 12, 8)
            .at(14, 0, 0, 0)
            .to_zoned(beijing())
            .unwrap();
        let mut d = Draft::new(0, None, date(2026, 12, 9), &now);
        d.subject = "  Review  ".into();
        d.location = " Room 4 ".into();
        let event = d.to_event(&beijing()).unwrap();
        assert_eq!(event.subject, "Review");
        assert_eq!(event.location, "Room 4");
        // 北京时间 9:00 = UTC 1:00。
        let start: Timestamp = "2026-12-09T01:00:00Z".parse().unwrap();
        assert_eq!(
            (event.start, event.end),
            (start.as_second(), start.as_second() + 3600)
        );
        assert!(event.uid.ends_with("@parley"));
        assert_ne!(
            event.uid,
            d.to_event(&beijing()).unwrap().uid,
            "每次新建都是新日程"
        );

        d.end_time = "08:30".into();
        assert!(d.to_event(&beijing()).is_err());
        d.end_time = "10:00".into();
        d.subject = " ".into();
        assert!(d.to_event(&beijing()).is_err());
    }

    #[test]
    fn all_day_drafts_use_inclusive_dates() {
        let mut d = Draft::new(0, None, date(2027, 1, 4), &Zoned::now());
        d.subject = "Trip".into();
        d.all_day = true;
        d.end_date = "2027-01-06".into();
        let event = d.to_event(&beijing()).unwrap();
        let start: Timestamp = "2027-01-04T00:00:00Z".parse().unwrap();
        assert_eq!(event.start, start.as_second());
        assert_eq!(event.end - event.start, 3 * DAY);
        d.end_date = "2027-01-03".into();
        assert!(d.to_event(&beijing()).is_err());
    }

    #[test]
    fn editing_round_trips_and_moving_the_start_keeps_the_length() {
        let event = CalendarEvent {
            id: "e1".into(),
            subject: "Offsite".into(),
            start: utc_day(date(2027, 1, 4)).unwrap(),
            end: utc_day(date(2027, 1, 6)).unwrap(),
            all_day: true,
            location: "Lake".into(),
            organizer: String::new(),
            show_as: String::new(),
            cancelled: false,
            calendar: "team".into(),
        };
        let mut d = Draft::edit(2, &event, &beijing());
        assert_eq!(d.editing.as_deref(), Some("e1"));
        assert_eq!((d.source, d.calendar.as_deref()), (2, Some("team")));
        assert_eq!(
            (d.start_date.as_str(), d.end_date.as_str()),
            ("2027-01-04", "2027-01-05")
        );
        let back = d.to_event(&beijing()).unwrap();
        assert_eq!((back.start, back.end), (event.start, event.end));
        d.set_start_date("2027-01-10".into());
        assert_eq!(d.end_date, "2027-01-11");

        let start: Timestamp = "2026-12-09T01:30:00Z".parse().unwrap();
        let timed = CalendarEvent {
            all_day: false,
            start: start.as_second(),
            end: start.as_second() + 2700,
            ..event
        };
        let d = Draft::edit(0, &timed, &beijing());
        assert_eq!(
            (
                d.start_date.as_str(),
                d.start_time.as_str(),
                d.end_time.as_str()
            ),
            ("2026-12-09", "09:30", "10:15")
        );
        let back = d.to_event(&beijing()).unwrap();
        assert_eq!((back.start, back.end), (timed.start, timed.end));
    }
}
