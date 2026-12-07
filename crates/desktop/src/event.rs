//! 从邮件加日程：把 AI 找出的日程换算成具体时间。Outlook 和 Google 登录的 Gmail 账号直接写入
//! 账号日历（见 `SyncConnection::add_event`）；应用专用密码账号或没有写入权限时生成 `.ics` 文件，
//! 交给系统默认的日历应用（Outlook、Windows 日历、macOS 日历等）导入。
//!
//! 来信写明时区时按该时区换算，否则按本机时区理解；界面显示换算后的本地时间，
//! 由用户在日历应用的导入窗口中确认。

use crate::lang::Lang;
use ai::EventProposal;
use jiff::civil::{Date, DateTime};
use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, Zoned};
use mail_core::Email;
use mail_sync::calendar::{NewEvent, to_ics};
use std::path::{Path, PathBuf};

/// 来信没写结束时间时，定时日程默认一小时。
const DEFAULT_MINUTES: i64 = 60;
const DAY: i64 = 86_400;

/// 换算好的一项日程。
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub event: NewEvent,
    /// 本地时间的说明，例如“3月5日 周四 15:00–16:00”、“Thu, Mar 5 15:00–16:00”。
    pub when: String,
    /// 来信时区与本机不同时，注明来信中的原始时间。
    pub source_time: Option<String>,
}

/// `±HH:MM` 转为偏移。
fn parse_offset(s: &str) -> Option<Offset> {
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    let (h, m) = rest.split_once(':')?;
    let secs = h.parse::<i32>().ok()? * 3600 + m.parse::<i32>().ok()? * 60;
    Offset::from_seconds(sign * secs).ok()
}

/// 界面文字所用的语言。
struct Words(Lang);

impl Words {
    fn tr(&self, zh: &'static str, en: &'static str) -> &'static str {
        match self.0 {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }

    fn day_label(&self, date: Date) -> String {
        let weekday = crate::dates::weekday_in(date, self.0);
        let day = crate::dates::month_day_in(date, self.0);
        match self.0 {
            Lang::Zh => format!("{day} {weekday}"),
            Lang::En => format!("{weekday}, {day}"),
        }
    }

    fn with_year(&self, date: Date, today: Date, label: String) -> String {
        if date.year() == today.year() {
            label
        } else {
            match self.0 {
                Lang::Zh => format!("{}年{label}", date.year()),
                Lang::En => format!("{label}, {}", date.year()),
            }
        }
    }
}

/// 把 AI 给出的日程换算为 UTC 时间。`tz` 为本机时区，`today` 用于决定是否显示年份。
pub fn plan(p: &EventProposal, email: &Email, tz: &TimeZone, today: Date) -> Option<Planned> {
    crate::lang::subscribe();
    plan_in(p, email, tz, today, crate::lang::current())
}

fn plan_in(
    p: &EventProposal,
    email: &Email,
    tz: &TimeZone,
    today: Date,
    lang: Lang,
) -> Option<Planned> {
    let w = Words(lang);
    let description = description(p, email, &w);
    let uid = uid(p, email);
    if p.all_day {
        let first: Date = p.start.parse().ok()?;
        let last: Date = p
            .end
            .as_deref()
            .and_then(|e| e.parse().ok())
            .filter(|e| *e >= first)
            .unwrap_or(first);
        let utc = |d: Date| -> Option<i64> {
            Some(d.to_zoned(TimeZone::UTC).ok()?.timestamp().as_second())
        };
        let start = utc(first)?;
        let end = utc(last)? + DAY;
        let mut when = w.with_year(first, today, w.day_label(first));
        if last != first {
            when.push_str(&format!("–{}", w.day_label(last)));
        }
        when.push_str(w.tr("（全天）", " (all day)"));
        return Some(Planned {
            event: NewEvent {
                uid,
                subject: p.title.clone(),
                start,
                end,
                all_day: true,
                location: p.location.clone(),
                description,
            },
            when,
            source_time: None,
        });
    }

    let zone = match p.utc_offset.as_deref() {
        Some(o) => TimeZone::fixed(parse_offset(o)?),
        None => tz.clone(),
    };
    let start_dt: DateTime = p.start.parse().ok()?;
    let start = start_dt.to_zoned(zone.clone()).ok()?;
    let end = p
        .end
        .as_deref()
        .and_then(|e| e.parse::<DateTime>().ok())
        .and_then(|e| e.to_zoned(zone.clone()).ok())
        .filter(|e| e.timestamp() > start.timestamp());
    let start_ts = start.timestamp().as_second();
    let end_ts = end
        .as_ref()
        .map(|e| e.timestamp().as_second())
        .unwrap_or(start_ts + DEFAULT_MINUTES * 60);

    let local =
        |ts: i64| -> Option<Zoned> { Some(Timestamp::from_second(ts).ok()?.to_zoned(tz.clone())) };
    let (ls, le) = (local(start_ts)?, local(end_ts)?);
    let range = |s: &Zoned, e: &Zoned| {
        let head = w.with_year(s.date(), today, w.day_label(s.date()));
        if s.date() == e.date() {
            format!("{head} {}–{}", s.strftime("%H:%M"), e.strftime("%H:%M"))
        } else {
            format!(
                "{head} {} – {} {}",
                s.strftime("%H:%M"),
                w.day_label(e.date()),
                e.strftime("%H:%M")
            )
        }
    };
    let mut when = range(&ls, &le);
    if end.is_none() {
        when.push_str(w.tr(
            "（来信未写结束时间，默认一小时）",
            " (no end time in the message; assuming one hour)",
        ));
    }
    let source_time = p
        .utc_offset
        .as_deref()
        .filter(|_| start.offset() != ls.offset())
        .map(|o| {
            let (day, time) = (w.day_label(start.date()), start.strftime("%H:%M"));
            match w.0 {
                Lang::Zh => format!("来信时间 {day} {time}（UTC{o}）"),
                Lang::En => format!("Time in the message: {day} {time} (UTC{o})"),
            }
        });
    Some(Planned {
        event: NewEvent {
            uid,
            subject: p.title.clone(),
            start: start_ts,
            end: end_ts,
            all_day: false,
            location: p.location.clone(),
            description,
        },
        when,
        source_time,
    })
}

/// 同一封邮件中的同一项日程总是得到同一个标识：重复点击时 Outlook（`transactionId`）
/// 和 Google（由标识算出的事件 ID）都不会重复创建，日历应用再次导入 `.ics` 时也会识别为同一项。
fn uid(p: &EventProposal, email: &Email) -> String {
    use sha2::{Digest, Sha256};
    let source = email
        .message_id
        .clone()
        .unwrap_or_else(|| format!("{}\n{}\n{:?}", email.from, email.subject, email.date));
    let digest = Sha256::digest(
        format!(
            "{source}\n{}\n{}\n{:?}\n{:?}",
            p.title, p.start, p.end, p.utc_offset
        )
        .as_bytes(),
    );
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}@letterdesk")
}

/// 日程备注：来自哪封邮件，以及来信原句。
fn description(p: &EventProposal, email: &Email, w: &Words) -> String {
    let mut text = match w.0 {
        Lang::Zh => format!("来自邮件：{}\n发件人：{}", email.subject, email.from),
        Lang::En => format!("From the email: {}\nSender: {}", email.subject, email.from),
    };
    if let Some(quote) = &p.quote {
        text.push_str(&format!("\n\n“{quote}”"));
    }
    text
}

/// 把日程写成 `.ics` 文件（放在临时目录的 `letterdesk` 子目录），返回文件路径。
pub fn write_ics(event: &NewEvent, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| t!("无法创建目录：{e}", "Could not create the folder: {e}"))?;
    let path = dir.join(format!(
        "event-{}.ics",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    let stamp = Timestamp::now().as_second();
    std::fs::write(&path, to_ics(event, stamp)).map_err(|e| {
        t!(
            "无法写入日程文件：{e}",
            "Could not write the event file: {e}"
        )
    })?;
    Ok(path)
}

pub fn ics_dir() -> PathBuf {
    std::env::temp_dir().join("letterdesk")
}

/// 用系统默认应用打开文件。设置了 `LETTERDESK_OPEN_WITH` 时改用该程序（桌面验收脚本用来记录打开的文件）。
pub fn open_with_default_app(path: &Path) -> Result<(), String> {
    let mut command = if let Some(program) = std::env::var_os("LETTERDESK_OPEN_WITH") {
        std::process::Command::new(program)
    } else if cfg!(windows) {
        // explorer 按文件类型的默认程序打开，且不会弹出控制台窗口。
        std::process::Command::new("explorer")
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    let mut child = command.arg(path).spawn().map_err(|e| {
        t!(
            "无法用默认应用打开 {}：{e}",
            "Could not open {} in the default app: {e}",
            path.display()
        )
    })?;
    // 在后台等它结束，避免留下僵尸进程。
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAYA: &str = "From: Maya Patel <maya@example.com>\r\n\
To: Lin Chen <lin@example.com>\r\n\
Subject: Pilot meeting\r\n\
\r\n\
Could we meet this Thursday at 3 pm?\r\n";

    fn proposal(
        start: &str,
        end: Option<&str>,
        all_day: bool,
        offset: Option<&str>,
    ) -> EventProposal {
        EventProposal {
            title: "与 Maya 通话".into(),
            start: start.into(),
            end: end.map(String::from),
            all_day,
            utc_offset: offset.map(String::from),
            location: "Teams".into(),
            quote: Some("Could we meet this Thursday at 3 pm?".into()),
        }
    }

    fn beijing() -> TimeZone {
        TimeZone::fixed(Offset::from_hours(8).unwrap())
    }

    fn today() -> Date {
        "2026-03-03".parse().unwrap()
    }

    fn plan(p: &EventProposal, email: &Email, tz: &TimeZone, today: Date) -> Option<Planned> {
        plan_in(p, email, tz, today, Lang::Zh)
    }

    #[test]
    fn english_labels() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = plan_in(
            &proposal("2026-03-05T15:00", None, false, Some("-05:00")),
            &email,
            &beijing(),
            today(),
            Lang::En,
        )
        .unwrap();
        assert_eq!(
            p.when,
            "Fri, Mar 6 04:00–05:00 (no end time in the message; assuming one hour)"
        );
        assert_eq!(
            p.source_time.as_deref(),
            Some("Time in the message: Thu, Mar 5 15:00 (UTC-05:00)")
        );
        assert!(
            p.event
                .description
                .starts_with("From the email: Pilot meeting\nSender: ")
        );
        let p = plan_in(
            &proposal("2027-01-04", Some("2027-01-06"), true, None),
            &email,
            &beijing(),
            today(),
            Lang::En,
        )
        .unwrap();
        assert_eq!(p.when, "Mon, Jan 4, 2027–Wed, Jan 6 (all day)");
    }

    #[test]
    fn local_time_without_offset_defaults_to_one_hour() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = plan(
            &proposal("2026-03-05T15:00", None, false, None),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        assert_eq!(
            p.when,
            "3月5日 周四 15:00–16:00（来信未写结束时间，默认一小时）"
        );
        assert_eq!(p.source_time, None);
        // 北京时间 15:00 即 UTC 07:00。
        let start: Timestamp = "2026-03-05T07:00:00Z".parse().unwrap();
        assert_eq!(p.event.start, start.as_second());
        assert_eq!(p.event.end - p.event.start, 3600);
        assert!(!p.event.all_day);
        assert!(p.event.description.contains("来自邮件：Pilot meeting"));
        assert!(
            p.event
                .description
                .contains("“Could we meet this Thursday at 3 pm?”")
        );
    }

    #[test]
    fn stated_offset_is_converted_to_local_time() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = plan(
            &proposal(
                "2026-03-05T15:00",
                Some("2026-03-05T15:30"),
                false,
                Some("-05:00"),
            ),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        // 纽约 15:00 = UTC 20:00 = 北京次日 04:00。
        assert_eq!(p.when, "3月6日 周五 04:00–04:30");
        assert_eq!(
            p.source_time.as_deref(),
            Some("来信时间 3月5日 周四 15:00（UTC-05:00）")
        );
        assert_eq!(p.event.end - p.event.start, 1800);
        // 与本机时区相同时不重复注明。
        let p = plan(
            &proposal("2026-03-05T15:00", None, false, Some("+08:00")),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        assert_eq!(p.source_time, None);
    }

    #[test]
    fn all_day_range_is_inclusive_and_shows_year_when_needed() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = plan(
            &proposal("2027-01-04", Some("2027-01-06"), true, None),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        assert_eq!(p.when, "2027年1月4日 周一–1月6日 周三（全天）");
        assert!(p.event.all_day);
        assert_eq!(p.event.end - p.event.start, 3 * DAY);
        let ics = to_ics(&p.event, 0);
        assert!(ics.contains("DTSTART;VALUE=DATE:20270104\r\n"));
        assert!(ics.contains("DTEND;VALUE=DATE:20270107\r\n"));
    }

    #[test]
    fn same_event_gets_the_same_uid() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = proposal("2026-03-05T15:00", None, false, None);
        let a = plan(&p, &email, &beijing(), today()).unwrap();
        let b = plan(&p, &email, &beijing(), today()).unwrap();
        assert_eq!(a.event.uid, b.event.uid);
        assert!(a.event.uid.ends_with("@letterdesk"));
        let other = plan(
            &proposal("2026-03-06T15:00", None, false, None),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        assert_ne!(a.event.uid, other.event.uid);
    }

    #[test]
    fn writes_ics_file() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let p = plan(
            &proposal("2026-03-05T15:00", None, false, None),
            &email,
            &beijing(),
            today(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = write_ics(&p.event, dir.path()).unwrap();
        assert_eq!(path.extension().unwrap(), "ics");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(text.contains("SUMMARY:与 Maya 通话\r\n"));
        assert!(text.contains("LOCATION:Teams\r\n"));
    }
}
