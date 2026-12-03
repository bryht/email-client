//! Outlook 日历（只读）：读取、分页、全天事件、缓存，以及较早登录（没有日历权限）的账号照常同步邮件。

use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{self, CalendarEvent};
use mail_sync::credentials::{MemoryStore, load_outlook_tokens, save_outlook_tokens};
use mail_sync::oauth::{CALENDAR_SCOPE, OutlookConfig, Tokens, begin_login};
use mail_sync::outlook::OutlookClient;
use mock_servers::{CLIENT_ID, Mailbox, graph};
use std::time::Duration;

const ADDRESS: &str = "lin@example.com";
const DAY: i64 = 86_400;

fn login(config: &OutlookConfig) -> Tokens {
    let login = begin_login(config).unwrap();
    let url = login.authorize_url.clone();
    let browser = std::thread::spawn(move || ureq::get(&url).call().unwrap());
    let tokens = login.finish(config, Duration::from_secs(10)).unwrap();
    browser.join().unwrap();
    tokens
}

fn expire(base: &str) {
    ureq::post(&format!("{base}/mock/expire-tokens"))
        .send_empty()
        .unwrap();
}

#[test]
fn reads_pages_of_events_and_caches_the_default_window() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let today = calendar::now().div_euclid(DAY) * DAY;
    mb.add_event(
        "Pilot review",
        today + 2 * DAY + 14 * 3600,
        today + 2 * DAY + 15 * 3600,
        false,
    );
    mb.add_event("Offsite", today + 5 * DAY, today + 7 * DAY, true);
    let cancelled = mb.add_event(
        "Old sync",
        today + DAY + 9 * 3600,
        today + DAY + 10 * 3600,
        false,
    );
    mb.edit_event(&cancelled, |e| {
        e.cancelled = true;
        e.location = "Room 4".into();
    });
    mb.add_event(
        "Far future",
        today + 200 * DAY,
        today + 200 * DAY + 3600,
        false,
    );
    mb.add_event("Long ago", today - 60 * DAY, today - 60 * DAY + 3600, false);

    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    let tokens = login(&config);
    assert!(tokens.has_scope(CALENDAR_SCOPE));
    let mut client = OutlookClient::new(config, tokens).with_page_size(2);
    let events = client.calendar_view(today, today + 30 * DAY).unwrap();
    let subjects: Vec<_> = events.iter().map(|e| e.subject.as_str()).collect();
    assert_eq!(subjects, ["Old sync", "Pilot review", "Offsite"]);
    let offsite: &CalendarEvent = &events[2];
    assert!(offsite.all_day);
    assert_eq!(
        (offsite.start, offsite.end),
        (today + 5 * DAY, today + 7 * DAY)
    );
    assert!(events[0].cancelled);
    assert_eq!(events[0].location, "Room 4");
    assert_eq!(events[1].organizer, "Lin Chen");

    // 通过账号刷新缓存：默认范围为前 42 天到后 70 天，不含更远和更早的事件。
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, client.tokens()).unwrap();
    let account = AccountConfig::Outlook {
        aliases: Vec::new(),
        address: ADDRESS.into(),
        client_id: CLIENT_ID.into(),
        base: Some(mock.base_url.clone()),
        days: Some(0),
    };
    let dir = tempfile::tempdir().unwrap();
    let cache = account
        .connection(&store, LoginMode::SavedOnly)
        .unwrap()
        .sync_calendar(dir.path())
        .unwrap()
        .unwrap();
    assert_eq!(cache.events.len(), 3);
    assert_eq!(
        calendar::load_cache(dir.path(), "LIN@example.com").unwrap(),
        Some(cache)
    );
}

#[test]
fn an_earlier_login_keeps_syncing_mail_and_asks_to_reconnect_for_the_calendar() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    mb.deliver(
        b"From: maya@example.com\r\nTo: lin@example.com\r\nSubject: Hi\r\n\r\nhello".to_vec(),
    )
    .unwrap();
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    // 模拟加入日历前登录的账号：当时没有请求 Calendars.Read，保存的令牌也没有记录权限。
    let mut legacy = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    legacy.scopes.retain(|s| s != CALENDAR_SCOPE);
    let mut tokens = login(&legacy);
    tokens.scope = None;
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &tokens).unwrap();
    let account = AccountConfig::Outlook {
        aliases: Vec::new(),
        address: ADDRESS.into(),
        client_id: CLIENT_ID.into(),
        base: Some(mock.base_url.clone()),
        days: Some(0),
    };
    let dir = tempfile::tempdir().unwrap();
    // 令牌过期后，刷新时只请求已经同意过的权限，邮件照常同步。
    expire(&mock.base_url);
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();
    assert_eq!(connection.sync(dir.path(), false).unwrap().downloaded, 1);
    let err = connection.sync_calendar(dir.path()).unwrap_err();
    assert!(err.to_string().contains("Reconnect"), "{err}");
    drop(connection);
    let refreshed = load_outlook_tokens(&store, ADDRESS).unwrap().unwrap();
    assert_ne!(refreshed.refresh_token, tokens.refresh_token);
    assert!(!refreshed.has_scope(CALENDAR_SCOPE));
    assert!(calendar::load_cache(dir.path(), ADDRESS).unwrap().is_none());

    // 重新连接（新登录请求全部权限）后可以读取日历。
    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    save_outlook_tokens(&store, ADDRESS, &login(&config)).unwrap();
    expire(&mock.base_url);
    let cache = account
        .connection(&store, LoginMode::SavedOnly)
        .unwrap()
        .sync_calendar(dir.path())
        .unwrap()
        .unwrap();
    assert!(cache.events.is_empty());
    assert!(
        load_outlook_tokens(&store, ADDRESS)
            .unwrap()
            .unwrap()
            .has_scope(CALENDAR_SCOPE)
    );
}
