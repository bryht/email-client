//! 生成回信的 MIME（PLAN 第 1 节“默认回复所有人”之后，由用户确认的收件人和正文）。
//!
//! - 主题：原主题前加 `Re: `（已有回复前缀时不重复）；
//! - 线程：`In-Reply-To` 为原信的 Message-ID，`References` 为原信的 References 加原信 Message-ID，
//!   对方的邮件客户端据此把回信放进原线程；
//! - 正文：纯文本与 HTML 两部分（multipart/alternative）；
//! - `Message-ID` 事先生成并返回，发送结果不明时据此到“已发送”核对。

use crate::SyncError;
use lettre::message::{
    Attachment as LAttachment, Mailbox as LMailbox, MultiPart, header::ContentType,
};
use lettre::{Address, Message};
use mail_core::{Email, Mailbox};

/// 用户确认后的回信内容。
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyDraft {
    /// 用户选择的发件地址。为空时使用来源账号主地址。
    pub sender: Option<String>,
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
    /// 纯文本正文（含签名）。
    pub text: String,
    /// HTML 正文（写信框清洗后的 HTML，含签名）。
    pub html: String,
}

/// 生成好的邮件。
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltMessage {
    /// 不带尖括号的 Message-ID。
    pub message_id: String,
    pub subject: String,
    pub raw: Vec<u8>,
    /// 信封收件人（To + Cc 的地址）。
    pub recipients: Vec<String>,
}

/// 写入 Gmail 草稿箱的新邮件草稿带有这个信头，值为 Parley 的草稿标识。
/// IMAP 草稿每次修改都是一封新邮件，靠它在各设备间认出同一份草稿；发出的邮件不带。
pub const DRAFT_ANCHOR: &str = "X-Parley-Draft";
/// 改名前（Letterdesk）写入的草稿用这个信头，读取时照常认出。
const LEGACY_DRAFT_ANCHOR: &str = "X-Letterdesk-Draft";

/// 草稿信头中的草稿标识；没有或不合规时为 `None`。
pub fn draft_anchor(mime: &mail_parser::Message<'_>) -> Option<String> {
    mime.header_raw(DRAFT_ANCHOR)
        .or_else(|| mime.header_raw(LEGACY_DRAFT_ANCHOR))
        .map(|v| v.trim().to_owned())
        .filter(|v| valid_anchor(v))
}

/// 草稿标识只允许字母、数字、`-`、`_`、`.`，避免写进信头时被改写。
pub fn valid_anchor(anchor: &str) -> bool {
    !anchor.is_empty()
        && anchor.len() <= 200
        && anchor
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 随邮件发出的附件（转发时取自原信）。
#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// 原信中的附件（含内嵌图片），按原顺序。没有文件名的用“附件 N”。
pub fn original_attachments(raw: &[u8]) -> Vec<Attachment> {
    let Some(message) = mail_parser::MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    message
        .attachments()
        .enumerate()
        .map(|(i, part)| {
            use mail_parser::MimeHeaders;
            let content_type = part.content_type().map_or_else(
                || "application/octet-stream".to_owned(),
                |t| match t.subtype() {
                    Some(sub) => format!("{}/{sub}", t.ctype()),
                    None => t.ctype().to_owned(),
                },
            );
            Attachment {
                name: part.attachment_name().map_or_else(
                    || mail_core::t!("附件 {}", "Attachment {}", i + 1),
                    str::to_owned,
                ),
                content_type,
                data: part.contents().to_vec(),
            }
        })
        .collect()
}

/// 转发主题：已有 `Fwd:` / `FW:` / `转发：` 等前缀时保持原样。
pub fn forward_subject(subject: &str) -> String {
    let lower = subject.trim().to_lowercase();
    if ["fwd:", "fw:", "转发:", "转发："]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        subject.trim().to_string()
    } else {
        format!("Fwd: {}", subject.trim())
    }
}

/// 回信主题：已有 `Re:` / `回复：` 等前缀时保持原样。
pub fn reply_subject(subject: &str) -> String {
    let lower = subject.trim().to_lowercase();
    if ["re:", "回复:", "回复：", "答复:", "答复："]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        subject.trim().to_string()
    } else {
        format!("Re: {}", subject.trim())
    }
}

fn mailbox(m: &Mailbox) -> Result<LMailbox, SyncError> {
    let address: Address = m.address.parse().map_err(|e| {
        SyncError::Protocol(mail_core::t!(
            "地址无效 {}：{e}",
            "Invalid address {}: {e}",
            m.address
        ))
    })?;
    Ok(LMailbox::new(m.name.clone(), address))
}

fn new_message_id(from: &Mailbox) -> String {
    let domain = from
        .address
        .rsplit_once('@')
        .map(|(_, d)| d)
        .filter(|d| !d.is_empty())
        .unwrap_or("parley.local");
    format!("{}@{domain}", uuid::Uuid::new_v4().simple())
}

/// 生成对 `original` 的回信。
pub fn build_reply(
    original: &Email,
    from: &Mailbox,
    draft: &ReplyDraft,
) -> Result<BuiltMessage, SyncError> {
    if draft.to.is_empty() && draft.cc.is_empty() {
        return Err(SyncError::Protocol(
            mail_core::i18n::tr("回信没有收件人", "The reply has no recipients").into(),
        ));
    }
    build(
        from,
        reply_subject(&original.subject),
        Some(original),
        draft,
        &[],
        None,
    )
}

/// 生成转发：带原信的线程引用（收件方据此知道来源），并附上原信的附件。
/// `anchor` 只用于写入草稿箱的版本。
pub fn build_forward(
    original: &Email,
    attachments: &[Attachment],
    from: &Mailbox,
    subject: &str,
    draft: &ReplyDraft,
    anchor: Option<&str>,
) -> Result<BuiltMessage, SyncError> {
    if draft.to.is_empty() && draft.cc.is_empty() {
        return Err(SyncError::Protocol(
            mail_core::i18n::tr("转发没有收件人", "The forward has no recipients").into(),
        ));
    }
    build(
        from,
        subject.trim().to_owned(),
        Some(original),
        draft,
        attachments,
        anchor,
    )
}

/// 生成一封新邮件（不属于任何已有线程）。`anchor` 只用于写入草稿箱的版本。
pub fn build_new(
    from: &Mailbox,
    subject: &str,
    draft: &ReplyDraft,
    anchor: Option<&str>,
) -> Result<BuiltMessage, SyncError> {
    if draft.to.is_empty() && draft.cc.is_empty() {
        return Err(SyncError::Protocol(
            mail_core::i18n::tr("新邮件没有收件人", "The new message has no recipients").into(),
        ));
    }
    build(from, subject.trim().to_owned(), None, draft, &[], anchor)
}

fn build(
    from: &Mailbox,
    subject: String,
    original: Option<&Email>,
    draft: &ReplyDraft,
    attachments: &[Attachment],
    anchor: Option<&str>,
) -> Result<BuiltMessage, SyncError> {
    let message_id = new_message_id(from);
    let mut builder = Message::builder()
        .from(mailbox(from)?)
        .subject(subject.clone())
        .message_id(Some(format!("<{message_id}>")));
    if let Some(anchor) = anchor.filter(|a| valid_anchor(a)) {
        use lettre::message::header::{HeaderName, HeaderValue};
        builder = builder.raw_header(HeaderValue::new(
            HeaderName::new_from_ascii_str(DRAFT_ANCHOR),
            anchor.to_owned(),
        ));
    }
    if let Some(original) = original
        && let Some(parent) = &original.message_id
    {
        builder = builder.in_reply_to(format!("<{parent}>"));
        let refs: Vec<String> = original
            .references
            .iter()
            .chain(std::iter::once(parent))
            .map(|r| format!("<{r}>"))
            .collect();
        builder = builder.references(refs.join(" "));
    }
    for m in &draft.to {
        builder = builder.to(mailbox(m)?);
    }
    for m in &draft.cc {
        builder = builder.cc(mailbox(m)?);
    }
    // 写信框里粘贴的图片是 data: 地址：换成 cid: 引用，图片作为内嵌部分（multipart/related）发出。
    let (html, images) = mail_core::inline::extract_data_images(&draft.html);
    let body = MultiPart::alternative_plain_html(draft.text.clone(), html);
    let body = if images.is_empty() {
        body
    } else {
        let mut related = MultiPart::related().multipart(body);
        for image in images {
            let content_type = ContentType::parse(&image.content_type)
                .unwrap_or(ContentType::parse("image/png").expect("valid type"));
            related = related.singlepart(
                LAttachment::new_inline_with_name(image.content_id.clone(), image.file_name())
                    .body(image.data, content_type),
            );
        }
        related
    };
    let body = if attachments.is_empty() {
        body
    } else {
        let mut mixed = MultiPart::mixed().multipart(body);
        for a in attachments {
            let content_type = ContentType::parse(&a.content_type)
                .unwrap_or(ContentType::parse("application/octet-stream").expect("valid type"));
            mixed = mixed
                .singlepart(LAttachment::new(a.name.clone()).body(a.data.clone(), content_type));
        }
        mixed
    };
    let message = builder.multipart(body).map_err(|e| {
        SyncError::Protocol(mail_core::t!(
            "无法生成邮件：{e}",
            "Cannot build the message: {e}"
        ))
    })?;
    let recipients = draft
        .to
        .iter()
        .chain(draft.cc.iter())
        .map(|m| m.address.clone())
        .collect();
    Ok(BuiltMessage {
        message_id,
        subject,
        raw: message.formatted(),
        recipients,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original() -> Email {
        Email::parse(
            "From: Maya Patel <maya@example.com>\r\nTo: Lin Chen <lin@example.com>\r\nCc: Alex Carter <alex@example.com>\r\nSubject: =?utf-8?b?6K+V54K55oql5Lu3?= pilot\r\nMessage-ID: <m2@example.com>\r\nReferences: <m1@example.com>\r\nIn-Reply-To: <m1@example.com>\r\n\r\nWould Thursday work?\r\n"
                .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn reply_threads_and_round_trips() {
        let orig = original();
        let me = Mailbox::new(Some("Lin Chen"), "lin@example.com");
        let draft = ReplyDraft {
            sender: None,
            to: vec![Mailbox::new(Some("Maya Patel"), "maya@example.com")],
            cc: vec![Mailbox::new(Some("Alex Carter"), "alex@example.com")],
            text: "Hi Maya,\n\n周四可以。\n\nBest,\nLin".into(),
            html: "<p>Hi Maya,</p><p><b>周四</b>可以。</p><p>Best,<br>Lin</p>".into(),
        };
        let built = build_reply(&orig, &me, &draft).unwrap();
        assert!(built.message_id.ends_with("@example.com"));
        assert_eq!(
            built.recipients,
            vec!["maya@example.com", "alex@example.com"]
        );

        let parsed = Email::parse(&built.raw).unwrap();
        assert_eq!(parsed.subject, "Re: 试点报价 pilot");
        assert_eq!(
            parsed.message_id.as_deref(),
            Some(built.message_id.as_str())
        );
        assert_eq!(parsed.in_reply_to, vec!["m2@example.com"]);
        assert_eq!(parsed.references, vec!["m1@example.com", "m2@example.com"]);
        assert_eq!(parsed.to[0].address, "maya@example.com");
        assert_eq!(parsed.cc[0].display_name(), "Alex Carter");
        assert!(parsed.body.contains("周四可以。"), "{}", parsed.body);
        assert!(parsed.html.contains("<b>周四</b>"), "{}", parsed.html);
    }

    #[test]
    fn subject_prefix_is_not_repeated() {
        assert_eq!(reply_subject("Re: Pilot"), "Re: Pilot");
        assert_eq!(reply_subject("回复：合同"), "回复：合同");
        assert_eq!(reply_subject("Pilot"), "Re: Pilot");
    }

    #[test]
    fn new_message_has_no_thread_headers() {
        let me = Mailbox::new(Some("Lin Chen"), "lin@example.com");
        let draft = ReplyDraft {
            sender: None,
            to: vec![Mailbox::new(None, "maya@example.com")],
            cc: vec![],
            text: "Hello".into(),
            html: "<p>Hello</p>".into(),
        };
        let built = build_new(&me, "  季度计划 ", &draft, None).unwrap();
        let anchored = build_new(&me, "x", &draft, Some("abc-1")).unwrap();
        let parse =
            |raw: &[u8]| draft_anchor(&mail_parser::MessageParser::default().parse(raw).unwrap());
        assert_eq!(parse(&anchored.raw).as_deref(), Some("abc-1"));
        let legacy = String::from_utf8(anchored.raw.clone())
            .unwrap()
            .replace(DRAFT_ANCHOR, LEGACY_DRAFT_ANCHOR);
        assert_eq!(parse(legacy.as_bytes()).as_deref(), Some("abc-1"));
        assert!(!String::from_utf8_lossy(&built.raw).contains(DRAFT_ANCHOR));
        assert!(!valid_anchor("a b") && !valid_anchor("x\r\nBcc: y"));
        let parsed = Email::parse(&built.raw).unwrap();
        assert_eq!(parsed.subject, "季度计划");
        assert!(parsed.in_reply_to.is_empty() && parsed.references.is_empty());
        assert_eq!(built.recipients, vec!["maya@example.com"]);
        let empty = ReplyDraft {
            to: vec![],
            ..draft
        };
        assert!(build_new(&me, "x", &empty, None).is_err());
    }

    #[test]
    fn forward_keeps_thread_reference_and_attachments() {
        let raw = b"From: Maya <maya@example.com>\r\nTo: lin@example.com\r\nSubject: Plan\r\nMessage-ID: <plan@example.com>\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n--B\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\nContent-Disposition: attachment; filename=\"plan.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n--B--\r\n";
        let original = Email::parse(raw).unwrap();
        let attachments = original_attachments(raw);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].name, "plan.pdf");
        assert_eq!(attachments[0].content_type, "application/pdf");
        assert_eq!(attachments[0].data, b"%PDF-1.4");
        let me = Mailbox::new(None, "lin@example.com");
        let draft = ReplyDraft {
            sender: None,
            to: vec![Mailbox::new(None, "casey@example.com")],
            cc: vec![],
            text: "FYI".into(),
            html: "<p>FYI</p>".into(),
        };
        let subject = forward_subject(&original.subject);
        assert_eq!(subject, "Fwd: Plan");
        assert_eq!(forward_subject("FW: Plan"), "FW: Plan");
        let built = build_forward(&original, &attachments, &me, &subject, &draft, None).unwrap();
        let parsed = mail_parser::MessageParser::default()
            .parse(&built.raw)
            .unwrap();
        assert_eq!(parsed.subject(), Some("Fwd: Plan"));
        assert_eq!(parsed.in_reply_to().as_text(), Some("plan@example.com"));
        assert_eq!(parsed.attachment_count(), 1);
        let copy = original_attachments(&built.raw);
        assert_eq!(copy, attachments);
        assert!(parsed.body_text(0).unwrap().contains("FYI"));
    }

    #[test]
    fn pasted_images_are_sent_inline() {
        let me = Mailbox::new(None, "lin@example.com");
        let png = mail_core::inline::data_uri("image/png", b"\x89PNG-shot");
        let html = format!("<p>Look:</p><p><img src=\"{png}\"></p>");
        let draft = ReplyDraft {
            sender: None,
            to: vec![Mailbox::new(None, "maya@example.com")],
            cc: vec![],
            text: "Look:".into(),
            html: html.clone(),
        };
        let built = build_new(&me, "Screenshot", &draft, None).unwrap();
        let raw = String::from_utf8_lossy(&built.raw);
        assert!(raw.contains("multipart/related"), "{raw}");
        assert!(!raw.contains("data:image"), "{raw}");
        let parsed = Email::parse(&built.raw).unwrap();
        assert!(parsed.html.contains("src=\"cid:img-"), "{}", parsed.html);
        assert_eq!(parsed.attachments.len(), 1);
        assert!(parsed.attachments[0].inline);
        assert!(parsed.attachments[0].name.ends_with(".png"));
        let images = mail_core::inline::inline_images(&built.raw);
        assert_eq!(images[0].data, b"\x89PNG-shot");
        // 读回草稿时还原成原来的写信框内容。
        let back = mail_core::inline::embed_inline_images(&parsed.html, &images);
        assert!(back.contains(&html), "{back}");
        // 转发时原信附件仍在外层，与内嵌图片分开。
        let original = original();
        let file = Attachment {
            name: "plan.pdf".into(),
            content_type: "application/pdf".into(),
            data: b"%PDF".to_vec(),
        };
        let forward = build_forward(&original, &[file], &me, "Fwd: x", &draft, None).unwrap();
        let parsed = Email::parse(&forward.raw).unwrap();
        let inline: Vec<bool> = parsed.attachments.iter().map(|a| a.inline).collect();
        assert_eq!(inline.iter().filter(|i| **i).count(), 1);
        assert_eq!(inline.len(), 2);
    }

    #[test]
    fn reply_needs_recipients() {
        let draft = ReplyDraft {
            sender: None,
            to: vec![],
            cc: vec![],
            text: "x".into(),
            html: "<p>x</p>".into(),
        };
        let me = Mailbox::new(None, "lin@example.com");
        assert!(build_reply(&original(), &me, &draft).is_err());
    }
}
