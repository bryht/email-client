//! 文件夹区：在服务商处归档、标为垃圾邮件和删除的邮件同步到对应文件夹，可以移回收件箱。

use mail_store::{Place, SpecialFolder};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::credentials::{MemoryStore, save_gmail_password, save_outlook_tokens};
use mail_sync::oauth::{OutlookConfig, begin_login};
use mock_servers::{APP_PASSWORD, CLIENT_ID, Folder, Mailbox, graph, imap};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const ADDRESS: &str = "lin@example.com";

/// 主题 → (位置, 邮件标识)。
fn placements(dir: &Path) -> BTreeMap<String, (Option<SpecialFolder>, String)> {
    let mut found = BTreeMap::new();
    mail_store::visit_placed(dir, |key, raw, place| {
        let folder = match place {
            Place::Conversation => None,
            Place::Filed(folder) => Some(folder),
            Place::Draft(_) => return,
        };
        let subject = mail_core::Email::parse(&raw).unwrap().subject;
        let id = key.strip_suffix(".eml").unwrap().to_owned();
        assert!(found.insert(subject, (folder, id)).is_none(), "重复的邮件");
    })
    .unwrap();
    found
}

fn deliver(mb: &Mailbox, subject: &str) -> u64 {
    mb.deliver(
        format!(
            "From: maya@example.com\r\nTo: {ADDRESS}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@test>\r\n\r\nNote about {subject}"
        )
        .into_bytes(),
    )
    .unwrap()
}

fn folder_of(mb: &Mailbox, subject: &str) -> Folder {
    let live: Vec<_> = mb
        .snapshot()
        .0
        .into_iter()
        .filter(|m| !m.deleted && m.email.subject == subject)
        .collect();
    assert_eq!(live.len(), 1, "{subject}");
    live[0].folder
}

/// `file` 模拟用户在网页版中把邮件移到某个文件夹。
fn exercise(
    account: &AccountConfig,
    store: &MemoryStore,
    mb: &Mailbox,
    file: impl Fn(u64, Folder),
) {
    let ids: BTreeMap<&str, u64> = ["kept", "archived", "spam", "deleted"]
        .into_iter()
        .map(|s| (s, deliver(mb, s)))
        .collect();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut connection = account.connection(store, LoginMode::SavedOnly).unwrap();
    connection.sync(dir, false).unwrap();
    assert!(placements(dir).values().all(|(folder, _)| folder.is_none()));

    file(ids["archived"], Folder::Archive);
    file(ids["spam"], Folder::Junk);
    file(ids["deleted"], Folder::Trash);
    connection.sync(dir, false).unwrap();
    let now = placements(dir);
    let folders: BTreeMap<&str, Option<SpecialFolder>> =
        now.iter().map(|(s, (f, _))| (s.as_str(), *f)).collect();
    assert_eq!(
        folders,
        BTreeMap::from([
            ("archived", Some(SpecialFolder::Archive)),
            ("deleted", Some(SpecialFolder::Trash)),
            ("kept", None),
            ("spam", Some(SpecialFolder::Junk)),
        ])
    );
    // 归档照常可搜；垃圾邮件和已删除不出现在搜索结果中。
    let found = |q: &str| mail_store::search(dir, q, 10).unwrap().unwrap().len();
    assert_eq!(found("about archived"), 1);
    assert_eq!(found("about spam"), 0);
    assert_eq!(found("about deleted"), 0);

    // 不在文件夹区的邮件不能“移回收件箱”。
    assert!(connection.restore_to_inbox(dir, &now["kept"].1).is_err());
    for (subject, folder) in [
        ("spam", SpecialFolder::Junk),
        ("archived", SpecialFolder::Archive),
        ("deleted", SpecialFolder::Trash),
    ] {
        let id = &placements(dir)[subject].1;
        assert_eq!(connection.restore_to_inbox(dir, id).unwrap(), folder);
        assert_eq!(folder_of(mb, subject), Folder::Inbox);
        assert_eq!(placements(dir)[subject].0, None, "{subject}");
        // 已经移回的邮件再次恢复会提示先同步，而不是重复操作。
        assert!(connection.restore_to_inbox(dir, id).is_err());
    }
    assert_eq!(placements(dir).len(), 4);
}

#[test]
fn gmail_archive_spam_and_trash_round_trip() {
    let mb = Mailbox::new(ADDRESS, "Lin");
    let server = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
    let account = AccountConfig::Gmail {
        google_oauth: false,
        aliases: Vec::new(),
        address: ADDRESS.into(),
        mock: Some(format!("127.0.0.1:{}:1", server.port)),
        days: Some(0),
    };
    let store = MemoryStore::default();
    save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
    // Gmail 的标签语义：移到别的文件夹后 X-GM-MSGID 不变。
    exercise(&account, &store, &mb, |n, folder| {
        assert!(mb.relocate(n, folder));
    });
}

#[test]
fn outlook_archive_junk_and_deleted_items_round_trip() {
    let mb = Mailbox::new(ADDRESS, "Lin");
    let graph = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let base = &graph.base_url;
    let config = OutlookConfig::with_base(base, base, CLIENT_ID);
    let login = begin_login(&config).unwrap();
    let url = login.authorize_url.clone();
    let browser = std::thread::spawn(move || ureq::get(&url).call().unwrap());
    let tokens = login.finish(&config, Duration::from_secs(10)).unwrap();
    browser.join().unwrap();
    let account = AccountConfig::Outlook {
        aliases: Vec::new(),
        address: ADDRESS.into(),
        client_id: CLIENT_ID.into(),
        base: Some(base.clone()),
        days: Some(0),
    };
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &tokens).unwrap();
    // Graph 移动邮件后给它新的 id，原文件夹的增量同步报告删除。
    exercise(&account, &store, &mb, |n, folder| {
        mb.move_as_new(n, folder).unwrap();
    });
}
