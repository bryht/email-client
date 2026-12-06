//! Outlook 日历：读取、分页、全天事件、缓存、从邮件加日程，
//! 以及较早登录（没有日历权限或只有只读权限）的账号照常同步邮件。

use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::calendar::{self, CalendarEvent, NewEvent};
use mail_sync::credentials::{MemoryStore, load_outlook_tokens, save_outlook_tokens};
use mail_sync::oauth::{CALENDAR_SCOPE, CALENDAR_WRITE_SCOPE, OutlookConfig, Tokens, begin_login};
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
    assert!(tokens.can_read_calendar() && tokens.can_write_calendar());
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
    // 模拟加入日历前登录的账号：当时没有请求日历权限，保存的令牌也没有记录权限。
    let mut legacy = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    legacy.scopes.retain(|s| s != CALENDAR_WRITE_SCOPE);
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
    assert!(!refreshed.can_read_calendar());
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
            .can_write_calendar()
    );
}

fn account(base: &str) -> AccountConfig {
    AccountConfig::Outlook {
        aliases: Vec::new(),
        address: ADDRESS.into(),
        client_id: CLIENT_ID.into(),
        base: Some(base.to_owned()),
        days: Some(0),
    }
}

fn meeting(start: i64) -> NewEvent {
    NewEvent {
        uid: "pilot-call@letterdesk".into(),
        subject: "Pilot call".into(),
        start,
        end: start + 1800,
        all_day: false,
        location: "Teams".into(),
        description: "来自邮件：Re: Pilot meeting".into(),
    }
}

#[test]
fn adds_an_event_from_mail_and_updates_the_cache() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &login(&config)).unwrap();
    let account = account(&mock.base_url);
    let dir = tempfile::tempdir().unwrap();
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();
    assert!(
        connection
            .sync_calendar(dir.path())
            .unwrap()
            .unwrap()
            .events
            .is_empty()
    );

    let today = calendar::now().div_euclid(DAY) * DAY;
    let start = today + 3 * DAY + 15 * 3600;
    let created = connection
        .add_event(dir.path(), None, &meeting(start))
        .unwrap()
        .unwrap();
    assert_eq!((created.start, created.end), (start, start + 1800));
    assert_eq!(created.location, "Teams");
    let stored = mb.events();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].body, "来自邮件：Re: Pilot meeting");
    // 同一日程重试时不重复创建。
    let again = connection
        .add_event(dir.path(), None, &meeting(start))
        .unwrap()
        .unwrap();
    assert_eq!(again.id, created.id);
    assert_eq!(mb.events().len(), 1);
    // 离线缓存立即包含新日程，日历页不必等下次同步。
    let cache = calendar::load_cache(dir.path(), ADDRESS).unwrap().unwrap();
    assert_eq!(cache.events, vec![created.clone()]);

    // 全天日程。
    let mut trip = meeting(today + 10 * DAY);
    trip.uid = "trip@letterdesk".into();
    trip.all_day = true;
    trip.end = today + 12 * DAY;
    let trip = connection
        .add_event(dir.path(), None, &trip)
        .unwrap()
        .unwrap();
    assert!(trip.all_day);
    assert_eq!(trip.end - trip.start, 2 * DAY);
    drop(connection);

    // 再次读取服务器时也能看到。
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();
    let cache = connection.sync_calendar(dir.path()).unwrap().unwrap();
    assert_eq!(cache.events.len(), 2);
}

#[test]
fn a_read_only_login_keeps_reading_and_asks_to_reconnect_before_adding() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    mb.add_event(
        "Standup",
        calendar::now() + DAY,
        calendar::now() + DAY + 900,
        false,
    );
    // 模拟改为读写之前登录的账号：只同意了 Calendars.Read。
    let mut read_only = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    for s in &mut read_only.scopes {
        if s == CALENDAR_WRITE_SCOPE {
            *s = CALENDAR_SCOPE.into();
        }
    }
    let tokens = login(&read_only);
    assert!(tokens.can_read_calendar() && !tokens.can_write_calendar());
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &tokens).unwrap();
    let account = account(&mock.base_url);
    let dir = tempfile::tempdir().unwrap();
    // 刷新时只请求已同意的只读权限，不会因读写权限被拒而连邮件也同步不了。
    expire(&mock.base_url);
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();
    assert_eq!(
        connection
            .sync_calendar(dir.path())
            .unwrap()
            .unwrap()
            .events
            .len(),
        1
    );
    let err = connection
        .add_event(dir.path(), None, &meeting(calendar::now() + 2 * DAY))
        .unwrap_err();
    assert!(err.to_string().contains("Reconnect"), "{err}");
    assert_eq!(mb.events().len(), 1);
    drop(connection);
    let refreshed = load_outlook_tokens(&store, ADDRESS).unwrap().unwrap();
    assert!(refreshed.can_read_calendar() && !refreshed.can_write_calendar());
}

#[test]
fn edits_and_deletes_events_and_keeps_the_cache_in_step() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let today = calendar::now().div_euclid(DAY) * DAY;
    let standup = mb.add_event(
        "Standup",
        today + DAY + 9 * 3600,
        today + DAY + 9 * 3600 + 900,
        false,
    );
    mb.edit_event(&standup, |e| e.body = "Agenda".into());
    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &login(&config)).unwrap();
    let account = account(&mock.base_url);
    let dir = tempfile::tempdir().unwrap();
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();
    assert_eq!(
        connection
            .sync_calendar(dir.path())
            .unwrap()
            .unwrap()
            .events
            .len(),
        1
    );

    // 改主题、时间和地点；没写备注时保留原有正文。
    let moved = today + 2 * DAY + 10 * 3600;
    let mut change = meeting(moved);
    change.uid = String::new();
    change.subject = "Standup (moved)".into();
    change.description = String::new();
    let saved = connection
        .update_event(dir.path(), &standup, &change)
        .unwrap();
    assert_eq!(saved.id, standup);
    assert_eq!((saved.start, saved.end), (moved, moved + 1800));
    assert_eq!(saved.subject, "Standup (moved)");
    let stored = &mb.events()[0];
    assert_eq!(
        (stored.location.as_str(), stored.body.as_str()),
        ("Teams", "Agenda")
    );
    let cache = calendar::load_cache(dir.path(), ADDRESS).unwrap().unwrap();
    assert_eq!(cache.events, vec![saved.clone()]);

    // 清空地点，改为全天。
    change.location.clear();
    change.all_day = true;
    change.start = today + 3 * DAY;
    change.end = today + 4 * DAY;
    let day = connection
        .update_event(dir.path(), &standup, &change)
        .unwrap();
    assert!(day.all_day && day.location.is_empty());
    assert_eq!(mb.events()[0].location, "");

    // 删除后服务器和缓存中都没有了；再删一次也算成功。
    connection.delete_event(dir.path(), &standup).unwrap();
    assert!(mb.events().is_empty());
    let cache = calendar::load_cache(dir.path(), ADDRESS).unwrap().unwrap();
    assert!(cache.events.is_empty());
    connection.delete_event(dir.path(), &standup).unwrap();
    // 已不存在的日程无法修改。
    let err = connection
        .update_event(dir.path(), &standup, &change)
        .unwrap_err();
    assert!(err.to_string().contains("no longer"), "{err}");
}

#[test]
fn several_calendars_can_be_listed_chosen_and_written_to() {
    let mb = Mailbox::new(ADDRESS, "Lin Chen");
    let mock = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
    let today = calendar::now().div_euclid(DAY) * DAY;
    let team = mb.add_calendar("Team", true);
    let holidays = mb.add_calendar("Holidays", false);
    mb.add_event(
        "Standup",
        today + DAY + 9 * 3600,
        today + DAY + 10 * 3600,
        false,
    );
    mb.add_event_in(
        &team,
        "Sprint review",
        today + 2 * DAY,
        today + 2 * DAY + 3600,
        false,
    );
    mb.add_event_in(
        &holidays,
        "New Year",
        today + 3 * DAY,
        today + 4 * DAY,
        true,
    );
    let config = OutlookConfig::with_base(&mock.base_url, &mock.base_url, CLIENT_ID);
    let store = MemoryStore::default();
    save_outlook_tokens(&store, ADDRESS, &login(&config)).unwrap();
    let account = account(&mock.base_url);
    let dir = tempfile::tempdir().unwrap();
    let mut connection = account.connection(&store, LoginMode::SavedOnly).unwrap();

    // 默认同步全部日历，并记下各日历的名称、能否写入和所在日历。
    let cache = connection.sync_calendar(dir.path()).unwrap().unwrap();
    let names: Vec<_> = cache
        .calendars
        .iter()
        .map(|c| (c.name.as_str(), c.primary, c.writable))
        .collect();
    assert_eq!(
        names,
        [
            ("Calendar", true, true),
            ("Team", false, true),
            ("Holidays", false, false)
        ]
    );
    let found: Vec<_> = cache
        .events
        .iter()
        .map(|e| (e.subject.as_str(), e.calendar.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("Standup", cache.calendars[0].id.as_str()),
            ("Sprint review", team.as_str()),
            ("New Year", holidays.as_str()),
        ]
    );

    // 不同步节假日日历：缓存立即去掉它的日程，之后同步和翻页读取也不再读它。
    calendar::save_choice(
        dir.path(),
        &calendar::CalendarChoice {
            account: ADDRESS.into(),
            hidden: vec![holidays.clone()],
        },
    )
    .unwrap();
    let cache = calendar::load_cache(dir.path(), ADDRESS).unwrap().unwrap();
    assert!(cache.events.iter().all(|e| e.calendar != holidays));
    assert_eq!(cache.calendars.len(), 3, "仍列出全部日历，方便以后重新勾选");
    let cache = connection.sync_calendar(dir.path()).unwrap().unwrap();
    assert_eq!(cache.events.len(), 2);
    let later = connection
        .calendar(dir.path(), today + 2 * DAY, today + 5 * DAY)
        .unwrap()
        .unwrap();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].subject, "Sprint review");

    // 写入选定的日历；只读日历拒绝。
    let created = connection
        .add_event(
            dir.path(),
            Some(&team),
            &meeting(today + 5 * DAY + 9 * 3600),
        )
        .unwrap()
        .unwrap();
    assert_eq!(created.calendar, team);
    assert!(
        mb.events()
            .iter()
            .any(|e| e.id == created.id && e.calendar == team)
    );
    let mut other = meeting(today + 6 * DAY);
    other.uid = "other@letterdesk".into();
    assert!(
        connection
            .add_event(dir.path(), Some(&holidays), &other)
            .is_err()
    );
    // 修改后仍记在原来的日历。
    let mut change = meeting(today + 7 * DAY);
    change.subject = "Moved".into();
    let saved = connection
        .update_event(dir.path(), &created.id, &change)
        .unwrap();
    assert_eq!(saved.calendar, team);
}
