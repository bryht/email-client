//! 列表和时间线中的日期：按本机时区显示，越近越简短。
//!
//! - 列表：今天显示时刻，昨天显示“昨天”，今年显示“3月13日”，更早显示“2025/12/1”；
//! - 时间线：日期加时刻，例如“3月13日 周五 14:05”。

use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

const WEEKDAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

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

pub fn short_in(date: Option<&str>, tz: &TimeZone, now: &Zoned) -> String {
    let Some(z) = parse(date, tz) else {
        return fallback(date);
    };
    let (day, today) = (z.date(), now.date());
    if day == today {
        z.strftime("%H:%M").to_string()
    } else if today.yesterday().is_ok_and(|y| y == day) {
        "昨天".into()
    } else if day.year() == today.year() {
        format!("{}月{}日", day.month(), day.day())
    } else {
        format!("{}/{}/{}", day.year(), day.month(), day.day())
    }
}

pub fn long_in(date: Option<&str>, tz: &TimeZone, now: &Zoned) -> String {
    let Some(z) = parse(date, tz) else {
        return fallback(date);
    };
    let (day, today) = (z.date(), now.date());
    let weekday = WEEKDAYS[usize::from(day.weekday().to_monday_zero_offset().unsigned_abs())];
    let time = z.strftime("%H:%M");
    if day == today {
        format!("今天 {time}")
    } else if today.yesterday().is_ok_and(|y| y == day) {
        format!("昨天 {time}")
    } else if day.year() == today.year() {
        format!("{}月{}日 {weekday} {time}", day.month(), day.day())
    } else {
        format!(
            "{}年{}月{}日 {weekday} {time}",
            day.year(),
            day.month(),
            day.day()
        )
    }
}

/// 列表中的简短日期（本机时区）。
pub fn short(date: Option<&str>) -> String {
    let tz = TimeZone::system();
    short_in(date, &tz, &Zoned::now().with_time_zone(tz.clone()))
}

/// 时间线中带时刻的日期（本机时区）。
pub fn long(date: Option<&str>) -> String {
    let tz = TimeZone::system();
    long_in(date, &tz, &Zoned::now().with_time_zone(tz.clone()))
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
        let at = |s: &str| short_in(Some(s), &tz, &now());
        assert_eq!(at("2026-12-02T01:05:00+00:00"), "09:05");
        assert_eq!(at("2026-12-01T01:05:00+00:00"), "昨天");
        assert_eq!(at("2026-03-13T01:05:00+00:00"), "3月13日");
        assert_eq!(at("2025-12-01T01:05:00+00:00"), "2025/12/1");
        // 按本机时区换日：UTC 前一天 20:00 在东八区已是今天。
        assert_eq!(at("2026-12-01T20:00:00+00:00"), "04:00");
        assert_eq!(short_in(Some("garbage-date"), &tz, &now()), "garbage-da");
        assert_eq!(short_in(None, &tz, &now()), "");
    }

    #[test]
    fn long_dates_include_weekday_and_time() {
        let tz = tz();
        let at = |s: &str| long_in(Some(s), &tz, &now());
        assert_eq!(at("2026-12-02T01:05:00+00:00"), "今天 09:05");
        assert_eq!(at("2026-03-13T01:05:00+00:00"), "3月13日 周五 09:05");
        assert_eq!(at("2025-12-01T01:05:00+00:00"), "2025年12月1日 周一 09:05");
    }
}
