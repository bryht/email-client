//! 账号日历（PLAN 第 3 节）：Outlook 用 Graph 的 `/me/calendars` 和各日历的 `calendarView`，
//! Google 用日历列表和各日历的事件，读取一段时间内的事件，缓存到邮箱目录的 `calendar.json`，
//! 离线时也能查看最近一次同步的日程。账号下有多个日历时，用户可以选择同步哪几个
//! （保存在邮箱目录的 `calendar-choice.json`）。
//!
//! 从邮件加日程或在日历页手动新建：Outlook 账号已授权读写日历时，用 Graph 直接写入默认日历
//! （`POST /me/events`）；其他情况生成 iCalendar（`.ics`，RFC 5545）文件，交给系统默认的日历应用导入。
//! 日历页还可以修改（`PATCH /me/events/{id}`）和删除（`DELETE /me/events/{id}`）已有的日程。

use crate::SyncError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// 缓存文件名，与邮箱数据库放在同一目录。
pub const CACHE_FILE: &str = "calendar.json";
/// 不同步的日历，与缓存放在同一目录。
pub const CHOICE_FILE: &str = "calendar-choice.json";

/// 同步时缓存的范围：从今天往前若干天到往后若干天，覆盖桌面月视图里本月和下个月的整张表格。
pub const CACHE_PAST_DAYS: i64 = 42;
pub const CACHE_FUTURE_DAYS: i64 = 70;

const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub id: String,
    pub subject: String,
    /// 开始和结束时间（UTC 秒）。全天事件是“日期”而非时刻：取当天 00:00 UTC，
    /// 显示时按日期理解，不做时区换算；结束日期不含当天。
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub organizer: String,
    /// Graph 的 `showAs`：free、tentative、busy、oof、workingElsewhere。
    #[serde(default)]
    pub show_as: String,
    #[serde(default)]
    pub cancelled: bool,
    /// 所在日历的标识（[`CalendarInfo::id`]）；较早的缓存中为空，按主日历理解。
    #[serde(default)]
    pub calendar: String,
}

/// 账号下的一个日历。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarInfo {
    /// Google 的主日历记作 `primary`，其余为日历 ID；Outlook 为 Graph 的日历 id。
    pub id: String,
    pub name: String,
    /// 服务商给的颜色（`#rrggbb`），没有时为空。
    #[serde(default)]
    pub color: String,
    /// 账号的主日历（Google）或默认日历（Outlook）。
    #[serde(default)]
    pub primary: bool,
    /// 能否新建、修改和删除其中的日程（订阅的节假日日历、他人只读共享的日历不能）。
    #[serde(default)]
    pub writable: bool,
}

/// 用户选择不同步的日历（保存在邮箱目录）。默认全部同步，新加入账号的日历也会同步。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarChoice {
    pub account: String,
    #[serde(default)]
    pub hidden: Vec<String>,
}

impl CalendarChoice {
    pub fn syncs(&self, calendar: &str) -> bool {
        !self.hidden.iter().any(|h| h == calendar)
    }
}

/// 读取不同步的日历；没有保存过或属于其他账号时为空（全部同步）。
pub fn load_choice(dir: &Path, account: &str) -> CalendarChoice {
    std::fs::read(dir.join(CHOICE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<CalendarChoice>(&bytes).ok())
        .filter(|c| c.account.eq_ignore_ascii_case(account))
        .unwrap_or_else(|| CalendarChoice {
            account: account.to_owned(),
            hidden: Vec::new(),
        })
}

/// 保存不同步的日历，并立即从缓存中去掉这些日历的日程（重新同步前日历页也不再显示）。
pub fn save_choice(dir: &Path, choice: &CalendarChoice) -> Result<(), SyncError> {
    let json = serde_json::to_vec_pretty(choice).map_err(|e| SyncError::Protocol(e.to_string()))?;
    write_atomic(dir, CHOICE_FILE, &json)?;
    if let Some(mut cache) = load_cache(dir, &choice.account)? {
        let before = cache.events.len();
        cache
            .events
            .retain(|e| e.calendar.is_empty() || choice.syncs(&e.calendar));
        if cache.events.len() != before {
            save_cache(dir, &cache)?;
        }
    }
    Ok(())
}

/// 邮箱目录中缓存的一段日程。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarCache {
    pub account: String,
    pub from: i64,
    pub to: i64,
    /// 读取时间（UTC 秒）。
    pub fetched_at: i64,
    pub events: Vec<CalendarEvent>,
    /// 账号下的全部日历（含不同步的），较早的缓存中为空。
    #[serde(default)]
    pub calendars: Vec<CalendarInfo>,
}

impl CalendarCache {
    pub fn covers(&self, from: i64, to: i64) -> bool {
        self.from <= from && to <= self.to
    }

    /// 与 `[from, to)` 有重叠的事件。
    pub fn between(&self, from: i64, to: i64) -> impl Iterator<Item = &CalendarEvent> {
        self.events
            .iter()
            .filter(move |e| e.start < to && e.end.max(e.start + 1) > from)
    }
}

pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// 同步时缓存的默认范围（按 UTC 日期对齐）。
pub fn default_window(now: i64) -> (i64, i64) {
    let today = now.div_euclid(DAY) * DAY;
    (
        today - CACHE_PAST_DAYS * DAY,
        today + CACHE_FUTURE_DAYS * DAY,
    )
}

/// Graph 查询参数使用的 UTC 时间，如 `2026-12-01T00:00:00Z`。
pub(crate) fn iso(ts: i64) -> String {
    let t =
        time::OffsetDateTime::from_unix_timestamp(ts).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// 解析 Graph 的 `dateTimeTimeZone`（请求时已要求 UTC），如 `2026-12-01T09:30:00.0000000`。
fn parse_utc(value: &Value) -> Option<i64> {
    let text = value["dateTime"].as_str()?;
    let zone = value["timeZone"].as_str().unwrap_or("UTC");
    if !zone.eq_ignore_ascii_case("UTC") {
        return None;
    }
    let (date, clock) = text.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut c = clock
        .split(['.', 'Z'])
        .next()?
        .split(':')
        .map(|p| p.parse::<u8>().ok());
    let (h, min, s) = (c.next()??, c.next()??, c.next().flatten().unwrap_or(0));
    let date = time::Date::from_calendar_date(
        i32::try_from(y).ok()?,
        time::Month::try_from(u8::try_from(m).ok()?).ok()?,
        u8::try_from(day).ok()?,
    )
    .ok()?;
    let time = time::Time::from_hms(h, min, s).ok()?;
    Some(date.with_time(time).assume_utc().unix_timestamp())
}

/// 把 `calendarView` 中的一项转换为事件；无法识别时间的项跳过。
pub(crate) fn parse_event(item: &Value) -> Option<CalendarEvent> {
    let all_day = item["isAllDay"].as_bool().unwrap_or(false);
    let mut start = parse_utc(&item["start"])?;
    let mut end = parse_utc(&item["end"]).unwrap_or(start);
    if all_day {
        // 全天事件只保留日期。
        start = start.div_euclid(DAY) * DAY;
        end = (end.div_euclid(DAY) * DAY).max(start + DAY);
    }
    Some(CalendarEvent {
        id: item["id"].as_str()?.to_owned(),
        subject: item["subject"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(mail_core::i18n::tr("（无主题）", "(no subject)"))
            .to_owned(),
        start,
        end,
        all_day,
        location: item["location"]["displayName"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        organizer: item["organizer"]["emailAddress"]["name"]
            .as_str()
            .or(item["organizer"]["emailAddress"]["address"].as_str())
            .unwrap_or_default()
            .to_owned(),
        show_as: item["showAs"].as_str().unwrap_or_default().to_owned(),
        cancelled: item["isCancelled"].as_bool().unwrap_or(false),
        calendar: String::new(),
    })
}

/// `/me/calendars` 中的一项。
pub(crate) fn parse_graph_calendar(item: &Value) -> Option<CalendarInfo> {
    Some(CalendarInfo {
        id: item["id"].as_str()?.to_owned(),
        name: item["name"].as_str().unwrap_or_default().to_owned(),
        color: item["hexColor"]
            .as_str()
            .filter(|c| c.starts_with('#'))
            .unwrap_or_default()
            .to_owned(),
        primary: item["isDefaultCalendar"].as_bool().unwrap_or(false),
        writable: item["canEdit"].as_bool().unwrap_or(false),
    })
}

/// 打包成 iCalendar 文件的一项日程。时间语义与 [`CalendarEvent`] 相同：
/// 定时日程为 UTC 秒；全天日程为当天 00:00 UTC，结束日期不含当天。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    /// 全局唯一的标识（iCalendar 的 `UID`），重复导入同一文件时日历应用据此识别。
    pub uid: String,
    pub subject: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub location: String,
    pub description: String,
}

/// Graph `POST /me/events` 的请求体。时间按 UTC 发送；`transactionId` 防止重试时重复创建。
pub(crate) fn graph_event(event: &NewEvent) -> Value {
    let time = |ts: i64| json!({ "dateTime": iso(ts).trim_end_matches('Z'), "timeZone": "UTC" });
    let end = if event.all_day {
        event.end.max(event.start + DAY)
    } else {
        event.end.max(event.start)
    };
    let mut body = json!({
        "subject": event.subject,
        "start": time(event.start),
        "end": time(end),
        "isAllDay": event.all_day,
        "showAs": if event.all_day { "free" } else { "busy" },
        "transactionId": event.uid,
    });
    if !event.location.trim().is_empty() {
        body["location"] = json!({ "displayName": event.location.trim() });
    }
    if !event.description.trim().is_empty() {
        body["body"] = json!({ "contentType": "text", "content": event.description.trim() });
    }
    body
}

/// Graph `PATCH /me/events/{id}` 的请求体：修改主题、时间和地点（清空地点时也发送）；
/// 备注为空时不改动原有正文。
pub(crate) fn graph_event_patch(event: &NewEvent) -> Value {
    let mut body = graph_event(event);
    if let Some(fields) = body.as_object_mut() {
        fields.remove("transactionId");
        fields.remove("showAs");
    }
    body["location"] = json!({ "displayName": event.location.trim() });
    body
}

/// 把新建的日程加入缓存（在缓存范围内时），保持按开始时间排序。
pub fn insert_cached(dir: &Path, account: &str, event: CalendarEvent) -> Result<(), SyncError> {
    replace_cached(dir, account, None, Some(event))
}

/// 修改或删除缓存中的一项日程：先去掉 `old_id`（以及同 id 的旧副本），
/// 再把 `event` 放回（在缓存范围内时），保持按开始时间排序。没有缓存时什么也不做。
pub fn replace_cached(
    dir: &Path,
    account: &str,
    old_id: Option<&str>,
    event: Option<CalendarEvent>,
) -> Result<(), SyncError> {
    let Some(mut cache) = load_cache(dir, account)? else {
        return Ok(());
    };
    let before = cache.events.len();
    cache
        .events
        .retain(|e| Some(e.id.as_str()) != old_id && event.as_ref().is_none_or(|n| n.id != e.id));
    let removed = cache.events.len() != before;
    let added = match event {
        Some(event) if cache.covers(event.start, event.end) => {
            cache.events.push(event);
            true
        }
        _ => false,
    };
    if !removed && !added {
        return Ok(());
    }
    cache.events.sort_by_key(|e| (e.start, e.end));
    save_cache(dir, &cache)
}

/// 生成只含一项日程的 iCalendar 文本（CRLF 换行，长行按 75 字节折行）。
/// `stamp` 为生成时间（UTC 秒）。
pub fn to_ics(event: &NewEvent, stamp: i64) -> String {
    let utc = |ts: i64| {
        let t = time::OffsetDateTime::from_unix_timestamp(ts)
            .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        )
    };
    let day = |ts: i64| utc(ts)[..8].to_owned();
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//Letterdesk//Letterdesk//ZH".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
        "METHOD:PUBLISH".to_owned(),
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{}", escape(&event.uid)),
        format!("DTSTAMP:{}", utc(stamp)),
    ];
    if event.all_day {
        let end = event.end.max(event.start + DAY);
        lines.push(format!("DTSTART;VALUE=DATE:{}", day(event.start)));
        lines.push(format!("DTEND;VALUE=DATE:{}", day(end)));
        lines.push("TRANSP:TRANSPARENT".to_owned());
    } else {
        lines.push(format!("DTSTART:{}", utc(event.start)));
        lines.push(format!("DTEND:{}", utc(event.end.max(event.start))));
    }
    lines.push(format!("SUMMARY:{}", escape(&event.subject)));
    if !event.location.trim().is_empty() {
        lines.push(format!("LOCATION:{}", escape(event.location.trim())));
    }
    if !event.description.trim().is_empty() {
        lines.push(format!("DESCRIPTION:{}", escape(event.description.trim())));
    }
    lines.push("END:VEVENT".to_owned());
    lines.push("END:VCALENDAR".to_owned());
    let mut out = String::new();
    for line in &lines {
        fold(line, &mut out);
    }
    out
}

/// TEXT 值的转义：反斜杠、分号、逗号和换行。
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// 按 75 字节折行（续行以一个空格开头），不在 UTF-8 字符中间断开。
fn fold(line: &str, out: &mut String) {
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// 读取缓存；没有缓存或属于其他账号时返回 None。
pub fn load_cache(dir: &Path, account: &str) -> Result<Option<CalendarCache>, SyncError> {
    let bytes = match std::fs::read(dir.join(CACHE_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let cache: CalendarCache = serde_json::from_slice(&bytes).map_err(|e| {
        SyncError::Protocol(mail_core::t!(
            "日历缓存无法读取：{e}",
            "Cannot read the calendar cache: {e}"
        ))
    })?;
    Ok(cache.account.eq_ignore_ascii_case(account).then_some(cache))
}

/// 先写临时文件再改名，读取方不会看到写了一半的缓存。
pub fn save_cache(dir: &Path, cache: &CalendarCache) -> Result<(), SyncError> {
    let json = serde_json::to_vec_pretty(cache).map_err(|e| SyncError::Protocol(e.to_string()))?;
    write_atomic(dir, CACHE_FILE, &json)
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), SyncError> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_timed_and_all_day_events() {
        let timed = parse_event(&json!({
            "id": "e1", "subject": "Pilot review", "isAllDay": false,
            "start": {"dateTime": "2026-12-03T14:30:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-03T15:00:00.0000000", "timeZone": "UTC"},
            "location": {"displayName": "Room 4"},
            "organizer": {"emailAddress": {"name": "Maya Patel", "address": "maya@example.com"}},
            "showAs": "tentative", "isCancelled": false,
        }))
        .unwrap();
        assert_eq!(iso(timed.start), "2026-12-03T14:30:00Z");
        assert_eq!(timed.end - timed.start, 1800);
        assert_eq!(
            (timed.location.as_str(), timed.organizer.as_str()),
            ("Room 4", "Maya Patel")
        );
        let day = parse_event(&json!({
            "id": "e2", "subject": " ", "isAllDay": true,
            "start": {"dateTime": "2026-12-05T00:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-05T00:00:00.0000000", "timeZone": "UTC"},
        }))
        .unwrap();
        assert!(day.all_day);
        assert_eq!(day.subject, "(no subject)");
        assert_eq!(day.end - day.start, DAY);
        // 不是 UTC 的时间无法可靠换算，跳过。
        assert!(
            parse_event(&json!({"id": "e3", "start": {"dateTime": "2026-12-05T09:00:00", "timeZone": "Pacific Standard Time"}}))
                .is_none()
        );
    }

    #[test]
    fn writes_ics_for_timed_and_all_day_events() {
        let start =
            parse_utc(&json!({"dateTime": "2026-03-05T15:00:00", "timeZone": "UTC"})).unwrap();
        let mut event = NewEvent {
            uid: "abc@letterdesk".into(),
            subject: "Pilot call; rollout, plan".into(),
            start,
            end: start + 1800,
            all_day: false,
            location: "Room 4".into(),
            description: "来自邮件：Re: Pilot meeting\nMaya Patel".into(),
        };
        let ics = to_ics(&event, start - DAY);
        assert!(ics.ends_with("END:VCALENDAR\r\n"));
        assert!(
            ics.lines().all(|l| l.len() <= 76),
            "每行不超过 75 字节加 CR"
        );
        assert!(ics.contains("\r\nDTSTART:20260305T150000Z\r\n"));
        assert!(ics.contains("\r\nDTEND:20260305T153000Z\r\n"));
        assert!(ics.contains("\r\nDTSTAMP:20260304T150000Z\r\n"));
        assert!(ics.contains("\r\nSUMMARY:Pilot call\\; rollout\\, plan\r\n"));
        assert!(ics.contains("\r\nLOCATION:Room 4\r\n"));
        assert!(ics.contains("DESCRIPTION:来自邮件：Re: Pilot meeting\\nMaya Patel"));

        event.all_day = true;
        event.start = start.div_euclid(DAY) * DAY;
        event.end = event.start;
        event.location.clear();
        event.description = "长".repeat(40);
        let ics = to_ics(&event, start);
        assert!(ics.contains("\r\nDTSTART;VALUE=DATE:20260305\r\n"));
        assert!(
            ics.contains("\r\nDTEND;VALUE=DATE:20260306\r\n"),
            "结束日期不含当天"
        );
        assert!(!ics.contains("LOCATION"));
        // 折行后去掉“CRLF + 空格”即还原原文。
        let unfolded = ics.replace("\r\n ", "");
        assert!(unfolded.contains(&format!("DESCRIPTION:{}\r\n", "长".repeat(40))));
        assert!(ics.lines().all(|l| l.len() <= 76));
    }

    #[test]
    fn cache_round_trips_per_account() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_cache(dir.path(), "a@example.com").unwrap().is_none());
        let (from, to) = default_window(1_796_000_000);
        let cache = CalendarCache {
            account: "A@example.com".into(),
            from,
            to,
            fetched_at: 1_796_000_000,
            events: vec![CalendarEvent {
                id: "1".into(),
                subject: "Standup".into(),
                start: from + DAY,
                end: from + DAY + 900,
                all_day: false,
                location: String::new(),
                organizer: String::new(),
                show_as: "busy".into(),
                cancelled: false,
                calendar: String::new(),
            }],
            calendars: Vec::new(),
        };
        save_cache(dir.path(), &cache).unwrap();
        let loaded = load_cache(dir.path(), "a@example.com").unwrap().unwrap();
        assert_eq!(loaded, cache);
        assert!(load_cache(dir.path(), "b@example.com").unwrap().is_none());
        assert!(loaded.covers(from + DAY, from + 2 * DAY));
        assert!(!loaded.covers(from - DAY, from + DAY));
        assert_eq!(loaded.between(from, from + DAY).count(), 0);
        assert_eq!(loaded.between(from + DAY, from + 2 * DAY).count(), 1);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "不留下临时文件"
        );
    }
}
