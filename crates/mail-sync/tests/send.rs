//! 回信与“发送中断”核对：对着本地模拟的 Outlook（Graph）和 Gmail（SMTP + IMAP）。

use mail_core::{Email, Mailbox as Addr};
use mail_sync::compose::ReplyDraft;
use mail_sync::gmail::{GmailConfig, forward_gmail, reply_gmail, send_new_gmail};
use mail_sync::oauth::{OutlookConfig, begin_login};
use mail_sync::outlook::OutlookClient;
use mail_sync::send::SendStatus;
use mock_servers::{APP_PASSWORD, CLIENT_ID, Folder, Mailbox, graph, imap, smtp};
use std::time::Duration;

fn mailbox() -> Mailbox {
    let mb = Mailbox::new("lin@example.com", "Lin Chen");
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    mb.load_dir(&samples).unwrap();
    mb
}

fn draft() -> ReplyDraft {
    ReplyDraft {
        sender: None,
        to: vec![Addr::new(Some("Maya Patel"), "maya@example.com")],
        cc: vec![Addr::new(Some("Alex Carter"), "alex@example.com")],
        text: "Hi Maya,\n\nThursday works.\n\nBest,\nLin".into(),
        html: "<p>Hi Maya,</p><p>Thursday works.</p><p>Best,<br>Lin</p>".into(),
    }
}

/// 找到样例里 Maya 的会议邮件。
fn maya(mb: &Mailbox) -> (u64, Email) {
    let (msgs, _) = mb.snapshot();
    let m = msgs
        .iter()
        .find(|m| m.email.subject == "Re: Pilot meeting")
        .unwrap();
    (m.n, m.email.clone())
}

fn sent_with_id(mb: &Mailbox, message_id: &str) -> Option<Email> {
    mb.snapshot()
        .0
        .into_iter()
        .find(|m| {
            m.folder == Folder::Sent
                && !m.deleted
                && m.email.message_id.as_deref() == Some(message_id)
        })
        .map(|m| m.email)
}

fn outlook_client(base: &str) -> OutlookClient {
    let config = OutlookConfig::with_base(base, base, CLIENT_ID);
    let login = begin_login(&config).unwrap();
    let url = login.authorize_url.clone();
    std::thread::spawn(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let _ = agent.get(&url).call();
    });
    let tokens = login.finish(&config, Duration::from_secs(10)).unwrap();
    OutlookClient::new(config, tokens)
}

#[test]
fn outlook_reply_all_and_interrupted_send() {
    let mb = mailbox();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let mut client = outlook_client(&mock.base_url);
    let (n, _) = maya(&mb);
    let original_id = format!("AAMkAG{n:08}");

    // 正常发送：服务器上的邮件带线程信息、用户确认的收件人与正文。
    let report = client.reply_all(&original_id, &draft()).unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("in sent items");
    assert_eq!(sent.subject, "Re: Pilot meeting");
    assert_eq!(sent.in_reply_to, vec!["maya-2@example.com"]);
    assert_eq!(
        sent.references,
        vec!["maya-1@example.com", "maya-2@example.com"]
    );
    assert_eq!(sent.to[0].address, "maya@example.com");
    assert_eq!(sent.cc[0].address, "alex@example.com");
    assert!(sent.html.contains("Thursday works."));
    // 草稿已不在“草稿”里。
    assert!(
        !mb.snapshot()
            .0
            .iter()
            .any(|m| m.folder == Folder::Drafts && !m.deleted)
    );

    // 服务器发出了但返回 503：到“已发送”核对后确认已发送。
    ureq::post(&format!("{}/mock/drop-next-send", mock.base_url))
        .send_empty()
        .unwrap();
    let report = client.reply_all(&original_id, &draft()).unwrap();
    assert_eq!(report.status, SendStatus::SentConfirmedAfterError);
    assert!(report.status.is_sent());

    // 服务器拒绝（不是草稿）：未发送。
    let status = client.send_draft(&original_id, "nope@x");
    assert!(matches!(status, SendStatus::NotSent(_)), "{status:?}");
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn gmail_reply_and_interrupted_send() {
    let mb = mailbox();
    let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = GmailConfig::plain(
        "127.0.0.1",
        imap.port,
        smtp.port,
        "lin@example.com",
        APP_PASSWORD,
    );
    let (_, original) = maya(&mb);
    let me = Addr::new(Some("Lin Chen"), "lin@example.com");

    let report = reply_gmail(&config, &original, &me, &draft()).unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("gmail saved it to Sent");
    assert_eq!(sent.in_reply_to, vec!["maya-2@example.com"]);
    assert_eq!(
        smtp.sent().last().unwrap().recipients,
        vec!["maya@example.com", "alex@example.com"]
    );

    // 服务器收下了但没回 250 就断开：核对后确认已发送。
    smtp.drop_next_after_data();
    let report = reply_gmail(&config, &original, &me, &draft()).unwrap();
    assert_eq!(report.status, SendStatus::SentConfirmedAfterError);

    // SMTP 连不上：核对“已发送”没有找到 → 未发送，可以重试。
    let mut down = config.clone();
    down.smtp_port = free_port();
    let report = reply_gmail(&down, &original, &me, &draft()).unwrap();
    assert!(
        matches!(report.status, SendStatus::NotSent(_)),
        "{:?}",
        report.status
    );

    // SMTP 和 IMAP 都连不上：无法核对 → 可能已发送，由用户决定。
    down.imap_port = free_port();
    let report = reply_gmail(&down, &original, &me, &draft()).unwrap();
    assert!(
        matches!(report.status, SendStatus::MaybeSent(_)),
        "{:?}",
        report.status
    );
}

#[test]
fn new_messages_through_outlook_and_gmail() {
    let mb = mailbox();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let mut client = outlook_client(&mock.base_url);
    let drafts = |mb: &Mailbox| {
        mb.snapshot()
            .0
            .iter()
            .filter(|m| m.folder == Folder::Drafts && !m.deleted)
            .count()
    };

    let report = client.send_new(" 季度计划 ", &draft()).unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("in sent items");
    assert_eq!(sent.subject, "季度计划");
    assert!(sent.in_reply_to.is_empty());
    assert_eq!(sent.cc[0].address, "alex@example.com");
    assert!(sent.html.contains("Thursday works."));
    assert_eq!(drafts(&mb), 0);

    // 返回 503 但已发出：核对确认；用同一草稿重试时服务器不会再发出第二封。
    ureq::post(&format!("{}/mock/drop-next-send", mock.base_url))
        .send_empty()
        .unwrap();
    let report = client.send_new("Plan", &draft()).unwrap();
    assert_eq!(report.status, SendStatus::SentConfirmedAfterError);
    let retry = client.send_draft(report.draft_id.as_deref().unwrap(), &report.message_id);
    assert!(matches!(retry, SendStatus::NotSent(_)), "{retry:?}");
    assert_eq!(drafts(&mb), 0);

    let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = GmailConfig::plain(
        "127.0.0.1",
        imap.port,
        smtp.port,
        "lin@example.com",
        APP_PASSWORD,
    );
    let me = Addr::new(Some("Lin Chen"), "lin@example.com");
    let report = send_new_gmail(&config, &me, "Hello", &draft()).unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("gmail saved it to Sent");
    assert_eq!(sent.subject, "Hello");
    assert!(sent.references.is_empty());
    assert_eq!(
        smtp.sent().last().unwrap().recipients,
        vec!["maya@example.com", "alex@example.com"]
    );
}

#[test]
fn forwards_through_outlook_and_gmail() {
    let mb = mailbox();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let mut client = outlook_client(&mock.base_url);
    let (n, original) = maya(&mb);
    let forward = ReplyDraft {
        sender: None,
        to: vec![Addr::new(Some("Casey"), "casey@example.com")],
        cc: vec![],
        text: "FYI\n\n---------- Forwarded message ---------\nWould Thursday work?".into(),
        html: "<p>FYI</p><p>---------- Forwarded message ---------</p><blockquote>Would Thursday work?</blockquote>".into(),
    };
    let report = client
        .forward(&format!("AAMkAG{n:08}"), "Fwd: Re: Pilot meeting", &forward)
        .unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("in sent items");
    assert_eq!(sent.subject, "Fwd: Re: Pilot meeting");
    assert_eq!(sent.to[0].address, "casey@example.com");
    assert!(sent.cc.is_empty());
    assert_eq!(sent.in_reply_to, vec!["maya-2@example.com"]);
    assert!(sent.html.contains("FYI"));

    let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = GmailConfig::plain(
        "127.0.0.1",
        imap.port,
        smtp.port,
        "lin@example.com",
        APP_PASSWORD,
    );
    let raw = mb.snapshot().0.into_iter().find(|m| m.n == n).unwrap().raw;
    let me = Addr::new(Some("Lin Chen"), "lin@example.com");
    let report = forward_gmail(
        &config,
        &original,
        &raw,
        &me,
        "Fwd: Re: Pilot meeting",
        &forward,
    )
    .unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = sent_with_id(&mb, &report.message_id).expect("gmail saved it to Sent");
    assert_eq!(sent.in_reply_to, vec!["maya-2@example.com"]);
    assert!(conversation::is_forward(&sent));
    assert_eq!(
        smtp.sent().last().unwrap().recipients,
        vec!["casey@example.com"]
    );
}

/// 写信框里粘贴的图片：Outlook 上传为内嵌附件，Gmail 放进 multipart/related；对方收到的正文用 cid: 引用。
#[test]
fn pasted_images_go_out_inline() {
    let shot = mail_core::inline::data_uri("image/png", b"\x89PNG-screenshot");
    let other = mail_core::inline::data_uri("image/png", b"\x89PNG-second");
    let with_images = |images: &[&str]| ReplyDraft {
        html: format!(
            "<p>See below:</p><p>{}</p>",
            images
                .iter()
                .map(|u| format!("<img src=\"{u}\">"))
                .collect::<String>()
        ),
        ..draft()
    };
    let inline_parts = |raw: &[u8]| {
        let mut ids: Vec<String> = mail_core::inline::inline_images(raw)
            .into_iter()
            .map(|i| i.content_id)
            .collect();
        ids.sort();
        ids
    };

    let mb = mailbox();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let mut client = outlook_client(&mock.base_url);
    let report = client
        .send_new("Screenshot", &with_images(&[&shot]))
        .unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let sent = mb
        .snapshot()
        .0
        .into_iter()
        .find(|m| m.email.message_id.as_deref() == Some(report.message_id.as_str()))
        .unwrap();
    assert!(!sent.email.html.contains("data:"), "{}", sent.email.html);
    let images = mail_core::inline::inline_images(&sent.raw);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, b"\x89PNG-screenshot");
    assert!(
        sent.email
            .html
            .contains(&format!("cid:{}", images[0].content_id))
    );
    assert!(sent.email.attachments.iter().all(|a| a.inline));

    // 草稿：重写时不重复上传；正文中删掉的图片从草稿附件中删掉。
    let etag = client
        .write_new_draft(
            None,
            None,
            "Draft",
            Some(&with_images(&[&shot, &shot])),
            false,
        )
        .unwrap()
        .unwrap();
    let draft_of = |mb: &Mailbox| {
        mb.snapshot()
            .0
            .into_iter()
            .find(|m| m.folder == Folder::Drafts && !m.deleted)
            .unwrap()
    };
    let stored = draft_of(&mb);
    assert_eq!(inline_parts(&stored.raw).len(), 1);
    assert_eq!(
        etag,
        format!("W/\"{}\"", stored.version),
        "etag after upload"
    );
    let id = stored.graph_id();
    let etag = client
        .write_new_draft(
            Some((&id, &etag)),
            None,
            "Draft",
            Some(&with_images(&[&shot, &other])),
            true,
        )
        .unwrap()
        .unwrap();
    assert_eq!(inline_parts(&draft_of(&mb).raw).len(), 2);
    let etag = client
        .write_new_draft(
            Some((&id, &etag)),
            None,
            "Draft",
            Some(&with_images(&[&other])),
            true,
        )
        .unwrap()
        .unwrap();
    let stored = draft_of(&mb);
    let left = mail_core::inline::inline_images(&stored.raw);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].data, b"\x89PNG-second");
    assert_eq!(etag, format!("W/\"{}\"", stored.version));
    // 读回的草稿还原成粘贴时的样子。
    let back = mail_core::inline::embed_inline_images(&stored.email.html, &left);
    assert!(back.contains(&format!("<img src=\"{other}\">")), "{back}");

    // Gmail：multipart/related。
    let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = GmailConfig::plain(
        "127.0.0.1",
        imap.port,
        smtp.port,
        "lin@example.com",
        APP_PASSWORD,
    );
    let me = Addr::new(Some("Lin Chen"), "lin@example.com");
    let report = send_new_gmail(&config, &me, "Shot", &with_images(&[&shot])).unwrap();
    assert_eq!(report.status, SendStatus::Sent);
    let raw = smtp.sent().last().unwrap().raw.clone();
    assert_eq!(inline_parts(&raw).len(), 1);
}
