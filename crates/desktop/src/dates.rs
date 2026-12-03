//! 列表和时间线中的日期：按本机时区显示，越近越简短。
//!
//! - 列表：今天显示时刻，昨天显示“Yesterday”，今年显示“Mar 13”，更早显示“Dec 1, 2025”；
//! - 时间线：日期加时刻，例如“Fri, Mar 13 14:05”。
//!
//! 界面语言为简体中文时用中文格式（“昨天”“3月13日 周五 14:05”）。

use crate::lang::Lang;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

const WEEKDAYS_ZH: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
const WEEKDAYS_EN: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_EN_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn lang() -> Lang {
    crate::lang::subscribe();
    crate::lang::current()
}

pub fn weekday_in(day: Date, lang: Lang) -> &'static str {
    let i = usize::from(day.weekday().to_monday_zero_offset().unsigned_abs());
    match lang {
        Lang::Zh => WEEKDAYS_ZH[i],
        Lang::En => WEEKDAYS_EN[i],
    }
}

/// 星期几的简称，按界面语言：`周五`、`Fri`。`i` 从星期一的 0 数起。
pub fn weekday_name(i: usize) -> &'static str {
    match lang() {
        Lang::Zh => WEEKDAYS_ZH[i % 7],
        Lang::En => WEEKDAYS_EN[i % 7],
    }
}

/// 某天的星期几简称。
pub fn weekday(day: Date) -> &'static str {
    weekday_in(day, lang())
}

pub fn month_day_in(day: Date, lang: Lang) -> String {
    match lang {
        Lang::Zh => format!("{}月{}日", day.month(), day.day()),
        Lang::En => format!("{} {}", MONTHS_EN[(day.month() - 1) as usize], day.day()),
    }
}

/// 不带年份的日期：`3月13日`、`Mar 13`。
pub fn month_day(day: Date) -> String {
    month_day_in(day, lang())
}

/// 月份标题：`2026年12月`、`December 2026`。
pub fn month_title(day: Date) -> String {
    match lang() {
        Lang::Zh => format!("{}年{}月", day.year(), day.month()),
        Lang::En => format!(
            "{} {}",
            MONTHS_EN_LONG[(day.month() - 1) as usize],
            day.year()
        ),
    }
}

/// 日期加时刻：`3月13日 14:05`、`Mar 13 14:05`。
pub fn month_day_time(z: &Zoned) -> String {
    format!("{} {}", month_day(z.date()), z.strftime("%H:%M"))
}

fn parse(date: Option<&str>, tz: &TimeZone) -> Option<Zoned> {
    date?
        .parse::<Timestamp>()
        .ok()
        .map(|t| t.to_zoned(tz.clone()))
}

/// 无法解析时退回原始字符串的日期部分。
fn fallback(date: Option<&str>) -> String {
    date.map(|d| d.chars().take(10).collect())
        .unwrap_or_default()
}

fn short_in(date: Option<&str>, tz: &TimeZone, now: &Zoned, lang: Lang) -> String {
    let Some(z) = parse(date, tz) else {
        return fallback(date);
    };
    let (day, today) = (z.date(), now.date());
    if day == today {
        z.strftime("%H:%M").to_string()
    } else if today.yesterday().is_ok_and(|y| y == day) {
        match lang {
            Lang::Zh => "昨天".into(),
            Lang::En => "Yesterday".into(),
        }
    } else if day.year() == today.year() {
        month_day_in(day, lang)
    } else {
        match lang {
            Lang::Zh => format!("{}/{}/{}", day.year(), day.month(), day.day()),
            Lang::En => format!("{}, {}", month_day_in(day, lang), day.year()),
        }
    }
}

fn long_in(date: Option<&str>, tz: &TimeZone, now: &Zoned, lang: Lang) -> String {
    let Some(z) = parse(date, tz) else {
        return fallback(date);
    };
    let (day, today) = (z.date(), now.date());
    let weekday = weekday_in(day, lang);
    let time = z.strftime("%H:%M");
    let yesterday = today.yesterday().is_ok_and(|y| y == day);
    match lang {
        Lang::Zh if day == today => format!("今天 {time}"),
        Lang::Zh if yesterday => format!("昨天 {time}"),
        Lang::Zh if day.year() == today.year() => {
            format!("{}月{}日 {weekday} {time}", day.month(), day.day())
        }
        Lang::Zh => format!(
            "{}年{}月{}日 {weekday} {time}",
            day.year(),
            day.month(),
            day.day()
        ),
        Lang::En if day == today => format!("Today {time}"),
        Lang::En if yesterday => format!("Yesterday {time}"),
        Lang::En if day.year() == today.year() => {
            format!("{weekday}, {} {time}", month_day_in(day, lang))
        }
        Lang::En => format!(
            "{weekday}, {}, {} {time}",
            month_day_in(day, lang),
            day.year()
        ),
    }
}

/// 列表中的简短日期（本机时区）。
pub fn short(date: Option<&str>) -> String {
    let tz = TimeZone::system();
    short_in(date, &tz, &Zoned::now().with_time_zone(tz.clone()), lang())
}

/// 时间线中带时刻的日期（本机时区）。
pub fn long(date: Option<&str>) -> String {
    let tz = TimeZone::system();
    long_in(date, &tz, &Zoned::now().with_time_zone(tz.clone()), lang())
}

/// 悬停提示中的完整时间。
pub fn exact(date: Option<&str>) -> String {
    match parse(date, &TimeZone::system()) {
        Some(z) => z.strftime("%Y-%m-%d %H:%M").to_string(),
        None => date.unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::fixed(jiff::tz::offset(8))
    }

    fn now() -> Zoned {
        "2026-12-02T10:00:00+08:00"
            .parse::<Timestamp>()
            .unwrap()
            .to_zoned(tz())
    }

    #[test]
    fn short_dates_shrink_with_age() {
        let tz = tz();
        let at = |s: &str, lang| short_in(Some(s), &tz, &now(), lang);
        assert_eq!(at("2026-12-02T01:05:00+00:00", Lang::En), "09:05");
        assert_eq!(at("2026-12-01T01:05:00+00:00", Lang::En), "Yesterday");
        assert_eq!(at("2026-03-13T01:05:00+00:00", Lang::En), "Mar 13");
        assert_eq!(at("2025-12-01T01:05:00+00:00", Lang::En), "Dec 1, 2025");
        assert_eq!(at("2026-12-01T01:05:00+00:00", Lang::Zh), "昨天");
        assert_eq!(at("2026-03-13T01:05:00+00:00", Lang::Zh), "3月13日");
        assert_eq!(at("2025-12-01T01:05:00+00:00", Lang::Zh), "2025/12/1");
        // 按本机时区换日：UTC 前一天 20:00 在东八区已是今天。
        assert_eq!(at("2026-12-01T20:00:00+00:00", Lang::En), "04:00");
        assert_eq!(
            short_in(Some("garbage-date"), &tz, &now(), Lang::En),
            "garbage-da"
        );
        assert_eq!(short_in(None, &tz, &now(), Lang::En), "");
    }

    #[test]
    fn long_dates_include_weekday_and_time() {
        let tz = tz();
        let at = |s: &str, lang| long_in(Some(s), &tz, &now(), lang);
        assert_eq!(at("2026-12-02T01:05:00+00:00", Lang::En), "Today 09:05");
        assert_eq!(
            at("2026-03-13T01:05:00+00:00", Lang::En),
            "Fri, Mar 13 09:05"
        );
        assert_eq!(
            at("2025-12-01T01:05:00+00:00", Lang::En),
            "Mon, Dec 1, 2025 09:05"
        );
        assert_eq!(at("2026-12-02T01:05:00+00:00", Lang::Zh), "今天 09:05");
        assert_eq!(
            at("2026-03-13T01:05:00+00:00", Lang::Zh),
            "3月13日 周五 09:05"
        );
        assert_eq!(
            at("2025-12-01T01:05:00+00:00", Lang::Zh),
            "2025年12月1日 周一 09:05"
        );
    }
}
