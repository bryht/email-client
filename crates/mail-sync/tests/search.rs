//! 在服务器上搜索更早的邮件：对着模拟的 Gmail（IMAP X-GM-RAW）和 Outlook（Graph $search）。

use mail_sync::gmail::{GmailConfig, search_server_gmail, sync_gmail_to_dir};
use mail_sync::oauth::{OutlookConfig, begin_login};
use mail_sync::outlook::OutlookClient;
use mock_servers::{APP_PASSWORD, CLIENT_ID, Mailbox, graph, imap};
use std::path::Path;
use std::time::Duration;

fn mailbox() -> Mailbox {
    let mb = Mailbox::new("lin@example.com", "Lin Chen");
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    mb.load_dir(&samples).unwrap();
    mb
}

fn subjects(dir: &Path) -> Vec<String> {
    let mut subjects = Vec::new();
    mail_store::visit_messages(dir, |_, raw| {
        subjects.push(mail_core::Email::parse(&raw).unwrap().subject);
    })
    .unwrap();
    subjects.sort();
    subjects
}

#[test]
fn gmail_server_search_downloads_mail_outside_the_sync_window() {
    let mb = mailbox();
    let server = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let mut config =
        GmailConfig::plain("127.0.0.1", server.port, 1, "lin@example.com", APP_PASSWORD);
    // 样例都在三月，最近 90 天的首次同步取不到。
    config.since_days = Some(90);
    let dir = tempfile::tempdir().unwrap();
    sync_gmail_to_dir(&config, dir.path()).unwrap();
    assert!(subjects(dir.path()).is_empty());

    let found = search_server_gmail(&config, dir.path(), "thursday PILOT").unwrap();
    assert_eq!(found.found, 2);
    assert_eq!(found.downloaded, 2);
    assert_eq!(
        subjects(dir.path()),
        vec!["Pilot rollout plan (HTML)", "Re: Pilot meeting"]
    );
    // 已在本地的不再下载；搜到的邮件进入全文索引。
    let again = search_server_gmail(&config, dir.path(), "thursday pilot").unwrap();
    assert_eq!((again.found, again.downloaded), (2, 0));
    let hits = mail_store::search(dir.path(), "rollout", 10)
        .unwrap()
        .unwrap();
    assert_eq!(hits.len(), 2);
    // 中文搜索词经 UTF8=ACCEPT 发送。
    let chinese = search_server_gmail(&config, dir.path(), "付款周期").unwrap();
    assert_eq!((chinese.found, chinese.downloaded), (1, 1));
    // 之后的增量同步不会删除这些不在同步范围内的邮件。
    sync_gmail_to_dir(&config, dir.path()).unwrap();
    assert_eq!(subjects(dir.path()).len(), 3);
    assert_eq!(
        search_server_gmail(&config, dir.path(), "no-such-words").unwrap(),
        Default::default()
    );
}

#[test]
fn outlook_server_search_downloads_missing_messages() {
    let mb = mailbox();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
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
    let mut client = OutlookClient::new(config, tokens);
    let ids = client.search("\"contract\" 45", 10).unwrap();
    assert!(ids.is_empty(), "样例中英文合同不存在");
    let ids = client.search("付款周期 45", 10).unwrap();
    assert_eq!(ids.len(), 1);
    let raw = client.download(&ids[0]).unwrap();
    assert_eq!(
        mail_core::Email::parse(&raw).unwrap().subject,
        "合同第三条修改意见"
    );
    assert_eq!(client.search("pilot", 1).unwrap().len(), 1);

    // 经账号连接搜索：下载进邮箱数据库，已有的不再下载。
    let store = mail_sync::credentials::MemoryStore::default();
    mail_sync::credentials::save_outlook_tokens(&store, "lin@example.com", client.tokens())
        .unwrap();
    let account = mail_sync::account::AccountConfig::Outlook {
        aliases: Vec::new(),
        address: "lin@example.com".into(),
        client_id: CLIENT_ID.into(),
        base: Some(mock.base_url.clone()),
        days: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut connection = account
        .connection(&store, mail_sync::account::LoginMode::SavedOnly)
        .unwrap();
    let first = connection.search_server(dir.path(), "付款周期").unwrap();
    assert_eq!((first.found, first.downloaded), (1, 1));
    assert_eq!(subjects(dir.path()), vec!["合同第三条修改意见"]);
    let again = connection.search_server(dir.path(), "付款周期").unwrap();
    assert_eq!((again.found, again.downloaded), (1, 0));
}
