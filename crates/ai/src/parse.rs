//! 校验模型输出。不符合约定格式的输出直接丢弃。

use crate::error::AiError;
use crate::model::{Analysis, Choice, Draft, EventProposal, Question, Translation};
use mail_core::Email;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

/// 从模型的文本输出中取出 JSON 对象：
/// 支持纯 JSON、```json 代码块，以及前后夹杂说明文字的情况。
pub(crate) fn extract_json(text: &str) -> Result<Value, AiError> {
    let trimmed = text.trim();
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim);
    if let Some(inner) = unfenced
        && let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(inner)
    {
        return Ok(v);
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && start < end
        && let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&trimmed[start..=end])
    {
        return Ok(v);
    }
    Err(AiError::InvalidOutput(
        mail_core::i18n::tr("输出中没有 JSON 对象", "The output contains no JSON object").into(),
    ))
}

#[derive(Deserialize)]
struct RawAnalysis {
    needs_reply: bool,
    reason: String,
    language: String,
    summary: String,
    questions: Vec<RawQuestion>,
    /// 较早的提示词和部分模型不输出这一项。
    #[serde(default)]
    events: Vec<RawEvent>,
}

#[derive(Deserialize)]
struct RawEvent {
    #[serde(default)]
    title: String,
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default)]
    all_day: bool,
    #[serde(default)]
    utc_offset: String,
    #[serde(default)]
    location: String,
    #[serde(default)]
    quote: String,
}

#[derive(Deserialize)]
struct RawQuestion {
    id: String,
    ask: String,
    #[serde(default)]
    quote: String,
    options: Vec<RawChoice>,
}

#[derive(Deserialize)]
struct RawChoice {
    id: String,
    label: String,
}

fn invalid(e: impl std::fmt::Display) -> AiError {
    AiError::InvalidOutput(e.to_string())
}

/// 把空白压成单个空格，用于核对原句。
fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn analysis(value: Value, email: &Email) -> Result<Analysis, AiError> {
    let raw: RawAnalysis = serde_json::from_value(value).map_err(invalid)?;
    if raw.questions.len() > 6 {
        return Err(invalid(mail_core::i18n::tr(
            "问题超过 6 个",
            "more than 6 questions",
        )));
    }
    let body = collapse(&email.body);
    let mut ids = HashSet::new();
    let mut questions = Vec::new();
    for q in raw.questions {
        let id = q.id.trim().to_string();
        if id.is_empty() || !ids.insert(id.clone()) {
            return Err(invalid(mail_core::t!(
                "问题编号为空或重复：{id:?}",
                "empty or repeated question id: {id:?}"
            )));
        }
        if q.ask.trim().is_empty() {
            return Err(invalid(mail_core::t!(
                "问题 {id} 没有内容",
                "question {id} is empty"
            )));
        }
        if q.options.is_empty() || q.options.len() > 5 {
            return Err(invalid(mail_core::t!(
                "问题 {id} 的选项数量不在 1 到 5 之间",
                "question {id} does not have 1 to 5 options"
            )));
        }
        let mut option_ids = HashSet::new();
        let mut options = Vec::new();
        for o in q.options {
            let oid = o.id.trim().to_string();
            if oid.is_empty() || !option_ids.insert(oid.clone()) || o.label.trim().is_empty() {
                return Err(invalid(mail_core::t!(
                    "问题 {id} 的选项编号或文字无效",
                    "question {id} has an invalid option id or label"
                )));
            }
            options.push(Choice {
                id: oid,
                label: o.label.trim().to_string(),
            });
        }
        // 原句必须真的出现在来信里，否则不显示，避免“点回原句”指向编造的内容。
        let quote = Some(q.quote.trim().to_string())
            .filter(|s| !s.is_empty())
            .filter(|s| body.contains(&collapse(s)));
        questions.push(Question {
            id,
            ask: q.ask.trim().to_string(),
            quote,
            options,
        });
    }
    // 日程只是附带的建议：格式不对的一项直接丢掉，不影响整次分析。
    let events = raw
        .events
        .into_iter()
        .filter_map(|e| event(e, &body))
        .take(crate::prompt::MAX_EVENTS)
        .collect();
    // 即使判断为不需要回复，也保留给出的问题，由用户决定是否回复。
    Ok(Analysis {
        needs_reply: raw.needs_reply,
        reason: raw.reason.trim().to_string(),
        language: raw.language.trim().to_string(),
        summary: raw.summary.trim().to_string(),
        questions,
        events,
    })
}

/// 校验并规范化一项日程；标题为空或时间无法识别时返回 `None`。
fn event(raw: RawEvent, body: &str) -> Option<EventProposal> {
    let title = raw.title.trim();
    if title.is_empty() {
        return None;
    }
    let start = raw.start.trim();
    // 全天与否以开始时间的写法为准：模型偶尔会把两者写得不一致。
    let all_day = match (date_time(start), date(start)) {
        (Some(_), _) => false,
        (None, Some(_)) => true,
        (None, None) => return None,
    };
    if raw.all_day && !all_day {
        // 标成全天却给了时刻：只保留日期。
        return event(
            RawEvent {
                start: start[..10].to_string(),
                end: raw.end.trim().get(..10).unwrap_or_default().to_string(),
                ..raw
            },
            body,
        );
    }
    let end = raw.end.trim();
    // 结束时间格式须与开始一致且不早于开始（同一格式下按字符串比较即按时间比较）；否则当作没写。
    let end = Some(end)
        .filter(|e| {
            if all_day {
                date(e).is_some()
            } else {
                date_time(e).is_some()
            }
        })
        .filter(|e| *e >= start && (all_day || *e > start))
        .map(String::from);
    let utc_offset = offset(raw.utc_offset.trim());
    if !raw.utc_offset.trim().is_empty() && utc_offset.is_none() {
        // 写了时区但无法识别：宁可不建，也不要建在错误的时间。
        return None;
    }
    let quote = Some(raw.quote.trim().to_string())
        .filter(|s| !s.is_empty())
        .filter(|s| body.contains(&collapse(s)));
    Some(EventProposal {
        title: title.to_string(),
        start: start.to_string(),
        end,
        all_day,
        utc_offset: if all_day { None } else { utc_offset },
        location: raw.location.trim().to_string(),
        quote,
    })
}

/// `YYYY-MM-DD`，且是真实存在的日期。
fn date(s: &str) -> Option<(u32, u32, u32)> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let part = s.get(r)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    ((1900..=2200).contains(&y) && (1..=days).contains(&d)).then_some((y, m, d))
}

/// `YYYY-MM-DDTHH:MM`。
fn date_time(s: &str) -> Option<(u32, u32, u32, u32, u32)> {
    let (day, clock) = s.split_once('T')?;
    let (y, m, d) = date(day)?;
    let (h, min) = clock.split_once(':')?;
    if h.len() != 2 || min.len() != 2 || !(h.bytes().chain(min.bytes())).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let (h, min) = (h.parse().ok()?, min.parse().ok()?);
    (h < 24 && min < 60).then_some((y, m, d, h, min))
}

/// 规范化 UTC 偏移为 `±HH:MM`：接受 `Z`、`UTC`、`+8`、`+0800`、`+08:00`、`UTC+8` 等写法。
/// 空字符串和无法识别的写法返回 `None`。
fn offset(s: &str) -> Option<String> {
    let s = s.trim();
    let upper = s.to_ascii_uppercase();
    let rest = upper
        .strip_prefix("UTC")
        .or_else(|| upper.strip_prefix("GMT"))
        .unwrap_or(&upper);
    if rest.is_empty() && !upper.is_empty() || rest == "Z" {
        return Some("+00:00".into());
    }
    let (sign, digits) = match rest.as_bytes().first()? {
        b'+' => ('+', &rest[1..]),
        b'-' | 0xE2 => ('-', rest.trim_start_matches(['-', '−'])),
        _ => return None,
    };
    let (h, m) = match digits.split_once(':') {
        Some((h, m)) => (h, m),
        None if digits.len() <= 2 => (digits, "0"),
        None if digits.len() == 4 => digits.split_at(2),
        None => return None,
    };
    if h.is_empty() || !(h.bytes().chain(m.bytes())).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if h > 14 || m >= 60 || (m != 0 && m != 30 && m != 45) {
        return None;
    }
    Some(format!("{sign}{h:02}:{m:02}"))
}

#[derive(Deserialize)]
struct RawDraft {
    body: String,
    language: String,
    #[serde(default)]
    back_translation: String,
}

pub(crate) fn draft(value: Value) -> Result<Draft, AiError> {
    let raw: RawDraft = serde_json::from_value(value).map_err(invalid)?;
    let body = raw.body.trim().to_string();
    if body.is_empty() {
        return Err(invalid(mail_core::i18n::tr(
            "草稿正文为空",
            "the draft body is empty",
        )));
    }
    Ok(Draft {
        body,
        language: raw.language.trim().to_string(),
        back_translation: Some(raw.back_translation.trim().to_string()).filter(|s| !s.is_empty()),
    })
}

#[derive(Deserialize)]
struct RawEvents {
    #[serde(default)]
    events: Vec<RawEvent>,
}

/// “生成日程”的结果：格式不对的日程丢掉，其余保留。
pub(crate) fn events(value: Value, email: &Email) -> Result<Vec<EventProposal>, AiError> {
    let raw: RawEvents = serde_json::from_value(value).map_err(invalid)?;
    let body = collapse(&email.body);
    Ok(raw
        .events
        .into_iter()
        .filter_map(|e| event(e, &body))
        .take(crate::prompt::MAX_EXTRACTED_EVENTS)
        .collect())
}

#[derive(Deserialize)]
struct RawInstruction {
    text: String,
}

/// 自定义操作的结果：一段不为空的文字。
pub(crate) fn instruction(value: Value) -> Result<String, AiError> {
    let raw: RawInstruction = serde_json::from_value(value).map_err(invalid)?;
    let text = raw.text.trim().to_string();
    if text.is_empty() {
        return Err(invalid(mail_core::i18n::tr(
            "结果为空",
            "the result is empty",
        )));
    }
    Ok(text)
}

#[derive(Deserialize)]
struct RawTranslation {
    #[serde(default)]
    language: String,
    segments: Vec<String>,
}

/// 翻译结果必须与输入的片段一一对应。
pub(crate) fn translation(value: Value, expected: usize) -> Result<Translation, AiError> {
    let raw: RawTranslation = serde_json::from_value(value).map_err(invalid)?;
    if raw.segments.len() != expected {
        return Err(invalid(mail_core::t!(
            "应有 {} 段译文，实际为 {} 段",
            "expected {} translated pieces, got {}",
            expected,
            raw.segments.len()
        )));
    }
    Ok(Translation {
        language: raw.language.trim().to_string(),
        segments: raw.segments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plain_fenced_and_wrapped_json() {
        assert!(extract_json(r#"{"a":1}"#).is_ok());
        assert!(extract_json("```json\n{\"a\":1}\n```").is_ok());
        assert!(extract_json("Here you go:\n{\"a\": {\"b\": 2}}\nThanks").is_ok());
        assert!(extract_json("no json here").is_err());
        assert!(extract_json("[1,2,3]").is_err());
    }

    #[test]
    fn validates_dates_and_offsets() {
        assert_eq!(date("2028-02-29"), Some((2028, 2, 29)));
        assert!(date("2026-02-29").is_none());
        assert!(date("2026-13-01").is_none());
        assert!(date("2026-1-01").is_none());
        assert_eq!(date_time("2026-12-03T14:30"), Some((2026, 12, 3, 14, 30)));
        assert!(date_time("2026-12-03T24:00").is_none());
        assert!(date_time("2026-12-03 14:30").is_none());
        for (raw, want) in [
            ("-05:00", Some("-05:00")),
            ("+8", Some("+08:00")),
            ("+0530", Some("+05:30")),
            ("UTC+8", Some("+08:00")),
            ("Z", Some("+00:00")),
            ("UTC", Some("+00:00")),
            ("−04:00", Some("-04:00")),
            ("", None),
            ("EST", None),
            ("+25:00", None),
        ] {
            assert_eq!(offset(raw).as_deref(), want, "{raw}");
        }
    }
}
