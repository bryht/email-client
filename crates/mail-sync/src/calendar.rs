//! Outlook 日历（只读，PLAN 第 3 节）：用 Graph 的 `calendarView` 读取一段时间内的事件，
//! 缓存到邮箱目录的 `calendar.json`，离线时也能查看最近一次同步的日程。

use crate::SyncError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// 缓存文件名，与邮箱数据库放在同一目录。
pub const CACHE_FILE: &str = "calendar.json";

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
    })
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
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(cache).map_err(|e| SyncError::Protocol(e.to_string()))?;
    let temp = dir.join(format!(
        "{CACHE_FILE}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&temp, json)?;
    std::fs::rename(&temp, dir.join(CACHE_FILE)).inspect_err(|_| {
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
            }],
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
