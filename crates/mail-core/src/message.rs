use crate::address::{Mailbox, normalize};
use crate::body::{has_quoted, strip_quoted};
use mail_parser::{Address, MessageParser, MessagePart, MimeHeaders};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("{}", crate::i18n::tr("无法解析邮件内容", "Cannot parse the message"))]
    Unparseable,
    #[error("{}", crate::i18n::tr("邮件缺少发件人", "The message has no sender"))]
    MissingFrom,
}

/// 一封已解析的邮件。
///
/// 实现 `Eq`：界面用 `Arc` 共享邮件列表，`Arc<T: Eq>` 比较时先比指针，同一份列表不必逐字节比较。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Email {
    pub message_id: Option<String>,
    pub subject: String,
    pub from: Mailbox,
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
    pub reply_to: Vec<Mailbox>,
    /// RFC 3339 格式的发送时间。
    pub date: Option<String>,
    /// 发送时间的 Unix 时间戳（秒，UTC），用于排序。
    pub timestamp: Option<i64>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    /// 纯文本正文；只有 HTML 时由解析器转换为文本。
    pub body: String,
    /// HTML 正文；只有纯文本时由解析器转换为简单 HTML。未经清洗，显示前必须隔离处理。
    pub html: String,
    /// 附件（含内嵌图片）的名称、类型和大小，按原顺序。内容不放在这里，打开时用
    /// [`Email::attachment_data`] 从 MIME 原文中取出。
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// 邮件中的一个附件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// 附件的文件名；没有文件名时为“附件 N”。来自发件人，可能含路径分隔符等字符，存盘前须另行处理。
    pub name: String,
    /// MIME 类型，例如 `application/pdf`。
    pub content_type: String,
    /// 解码后的字节数。
    pub size: usize,
    /// 正文用 `cid:` 引用的内嵌图片：随正文显示，不在附件列表中列出。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inline: bool,
}

/// 回复时的默认收件人。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyRecipients {
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
}

impl Email {
    /// 解析一封 RFC 5322 邮件（`.eml` 文件内容）。
    pub fn parse(raw: &[u8]) -> Result<Self, ParseError> {
        let msg = MessageParser::default()
            .parse(raw)
            .ok_or(ParseError::Unparseable)?;

        let from = mailboxes(msg.from())
            .into_iter()
            .next()
            .ok_or(ParseError::MissingFrom)?;

        let html = msg.body_html(0).map(|b| b.into_owned()).unwrap_or_default();
        let referenced = crate::inline::referenced_content_ids(&html);
        Ok(Self {
            message_id: msg.message_id().map(String::from),
            subject: msg.subject().unwrap_or_default().to_string(),
            from,
            to: mailboxes(msg.to()),
            cc: mailboxes(msg.cc()),
            reply_to: mailboxes(msg.reply_to()),
            date: msg.date().map(|d| d.to_rfc3339()),
            timestamp: msg.date().map(|d| d.to_timestamp()),
            in_reply_to: text_list(msg.in_reply_to()),
            references: text_list(msg.references()),
            body: msg
                .body_text(0)
                .map(|b| b.replace("\r\n", "\n"))
                .unwrap_or_default(),
            attachments: msg
                .attachments()
                .enumerate()
                .map(|(i, part)| {
                    let content_type = content_type(part);
                    let inline = crate::inline::is_inline_image_type(&content_type)
                        && part
                            .content_id()
                            .map(crate::inline::clean_content_id)
                            .is_some_and(|id| {
                                referenced.iter().any(|r| r.eq_ignore_ascii_case(&id))
                            });
                    Attachment {
                        name: attachment_name(i, part),
                        content_type,
                        size: part.contents().len(),
                        inline,
                    }
                })
                .collect(),
            html,
        })
    }

    /// 从 MIME 原文中取出第 `index` 个附件（与 [`Email::attachments`] 的顺序一致）的内容。
    pub fn attachment_data(raw: &[u8], index: usize) -> Option<Vec<u8>> {
        let msg = MessageParser::default().parse(raw)?;
        let part = msg.attachments().nth(index)?;
        Some(part.contents().to_vec())
    }

    /// 去掉引用历史后的正文。
    pub fn new_content(&self) -> String {
        strip_quoted(&self.body)
    }

    /// 正文是否引用了之前的邮件（回复或转发时附带的上下文）。
    pub fn has_quoted_history(&self) -> bool {
        has_quoted(&self.body)
    }

    /// 按“默认回复所有人”的规则确定收件人：
    /// To 为原信的 Reply-To（没有时为发件人），Cc 为原信的其他 To 和 Cc；
    /// 去掉自己（`me` 中的地址）和重复地址。
    /// 回复自己发出的邮件时沿用原信的 To 和 Cc，好让对方仍在“收件人”里。
    pub fn reply_all_recipients(&self, me: &[String]) -> ReplyRecipients {
        let mine: Vec<String> = me.iter().map(|a| normalize(a)).collect();
        let mut seen: Vec<String> = Vec::new();
        let mut take = |m: &Mailbox| -> Option<Mailbox> {
            let key = m.normalized();
            if key.is_empty() || mine.contains(&key) || seen.contains(&key) {
                return None;
            }
            seen.push(key);
            Some(m.clone())
        };

        let primary: Vec<Mailbox> = if self.reply_to.is_empty() {
            vec![self.from.clone()]
        } else {
            self.reply_to.clone()
        };
        let from_me = mine.contains(&self.from.normalized())
            && primary.iter().all(|m| mine.contains(&m.normalized()));
        if from_me {
            let to: Vec<Mailbox> = self.to.iter().filter_map(&mut take).collect();
            let cc: Vec<Mailbox> = self.cc.iter().filter_map(&mut take).collect();
            return ReplyRecipients { to, cc };
        }
        let to: Vec<Mailbox> = primary.iter().filter_map(&mut take).collect();
        let cc: Vec<Mailbox> = self
            .to
            .iter()
            .chain(self.cc.iter())
            .filter_map(&mut take)
            .collect();
        ReplyRecipients { to, cc }
    }
}

fn attachment_name(index: usize, part: &MessagePart<'_>) -> String {
    match part.attachment_name().map(str::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => crate::t!("附件 {}", "Attachment {}", index + 1),
    }
}

pub(crate) fn content_type(part: &MessagePart<'_>) -> String {
    part.content_type().map_or_else(
        || "application/octet-stream".to_owned(),
        |t| match t.subtype() {
            Some(sub) => format!("{}/{sub}", t.ctype()).to_ascii_lowercase(),
            None => t.ctype().to_ascii_lowercase(),
        },
    )
}

fn mailboxes(addr: Option<&Address<'_>>) -> Vec<Mailbox> {
    let Some(addr) = addr else {
        return Vec::new();
    };
    addr.iter()
        .filter_map(|a| {
            let address = a.address.as_deref()?;
            Some(Mailbox::new(a.name.as_deref(), address))
        })
        .collect()
}

fn text_list(value: &mail_parser::HeaderValue<'_>) -> Vec<String> {
    value
        .as_text_list()
        .map(|list| list.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAYA: &str = "From: Maya Patel <maya@example.com>\r\n\
To: Lin Chen <lin@example.com>\r\n\
Cc: Alex Carter <alex@example.com>\r\n\
Subject: Pilot meeting\r\n\
Date: Tue, 3 Mar 2026 10:00:00 +0000\r\n\
Message-ID: <m2@example.com>\r\n\
In-Reply-To: <m1@example.com>\r\n\
References: <m1@example.com>\r\n\
\r\n\
Looping in Alex. Would Thursday at 3 pm work?\r\n\
\r\n\
On Mon, 2 Mar 2026 at 09:00, Maya <maya@example.com> wrote:\r\n\
> Could we meet this Thursday?\r\n";

    #[test]
    fn parses_headers_and_body() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        assert_eq!(email.subject, "Pilot meeting");
        assert_eq!(email.from.address, "maya@example.com");
        assert_eq!(email.from.display_name(), "Maya Patel");
        assert_eq!(email.to.len(), 1);
        assert_eq!(email.cc[0].address, "alex@example.com");
        assert_eq!(email.message_id.as_deref(), Some("m2@example.com"));
        assert_eq!(email.timestamp, Some(1_772_532_000));
        assert_eq!(email.in_reply_to, vec!["m1@example.com"]);
        assert_eq!(
            email.new_content(),
            "Looping in Alex. Would Thursday at 3 pm work?"
        );
    }

    #[test]
    fn reply_all_drops_self_and_keeps_cc() {
        let email = Email::parse(MAYA.as_bytes()).unwrap();
        let r = email.reply_all_recipients(&["LIN@example.com".into()]);
        assert_eq!(r.to.len(), 1);
        assert_eq!(r.to[0].address, "maya@example.com");
        assert_eq!(r.cc.len(), 1);
        assert_eq!(r.cc[0].address, "alex@example.com");
    }

    #[test]
    fn reply_all_uses_reply_to_and_dedupes() {
        let raw = "From: Shop <noreply@shop.com>\r\nReply-To: support@shop.com\r\nTo: me@x.com, support@shop.com\r\nSubject: Order\r\n\r\nHi";
        let email = Email::parse(raw.as_bytes()).unwrap();
        let r = email.reply_all_recipients(&["me@x.com".into()]);
        assert_eq!(r.to, vec![Mailbox::new(None, "support@shop.com")]);
        assert!(r.cc.is_empty());
    }

    #[test]
    fn reply_all_to_own_message_keeps_original_recipients() {
        let raw = "From: Lin <lin@example.com>\r\nTo: Maya <maya@example.com>\r\nCc: alex@example.com, lin@example.com\r\nSubject: Plan\r\n\r\nHi";
        let email = Email::parse(raw.as_bytes()).unwrap();
        let r = email.reply_all_recipients(&["LIN@example.com".into()]);
        assert_eq!(r.to, vec![Mailbox::new(Some("Maya"), "maya@example.com")]);
        assert_eq!(r.cc, vec![Mailbox::new(None, "alex@example.com")]);
    }

    #[test]
    fn extracts_html_part() {
        let raw = "From: a@b.com\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=XX\r\n\r\n--XX\r\nContent-Type: text/plain\r\n\r\nHello\r\n--XX\r\nContent-Type: text/html\r\n\r\n<p><b>Hello</b></p>\r\n--XX--\r\n";
        let email = Email::parse(raw.as_bytes()).unwrap();
        assert_eq!(email.body.trim(), "Hello");
        assert!(email.html.contains("<b>Hello</b>"));
    }

    #[test]
    fn lists_attachments_and_reads_their_contents() {
        let raw = b"From: Maya <maya@example.com>\r\nTo: lin@example.com\r\nSubject: Plan\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n--B\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\nContent-Disposition: attachment; filename=\"plan.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n--B\r\nContent-Type: image/PNG\r\nContent-Disposition: attachment\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n--B--\r\n";
        let email = Email::parse(raw).unwrap();
        assert_eq!(email.body.trim(), "See attached.");
        assert_eq!(
            email.attachments,
            vec![
                Attachment {
                    name: "plan.pdf".into(),
                    content_type: "application/pdf".into(),
                    size: 8,
                    inline: false,
                },
                Attachment {
                    name: "Attachment 2".into(),
                    content_type: "image/png".into(),
                    size: 4,
                    inline: false,
                },
            ]
        );
        assert_eq!(Email::attachment_data(raw, 0).unwrap(), b"%PDF-1.4");
        assert_eq!(Email::attachment_data(raw, 1).unwrap(), b"\x89PNG");
        assert!(Email::attachment_data(raw, 2).is_none());
    }

    #[test]
    fn plain_message_has_no_attachments() {
        assert!(
            Email::parse(MAYA.as_bytes())
                .unwrap()
                .attachments
                .is_empty()
        );
    }

    #[test]
    fn missing_from_is_an_error() {
        let raw = "To: a@b.com\r\nSubject: x\r\n\r\nbody";
        assert!(matches!(
            Email::parse(raw.as_bytes()),
            Err(ParseError::MissingFrom)
        ));
    }
}
