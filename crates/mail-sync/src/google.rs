//! Google desktop authorization, Gmail identity and read-only calendars (every calendar in the
//! account's calendar list).
use crate::SyncError;
use crate::account::GoogleClient;
use crate::calendar::{CalendarEvent, iso};
use crate::credentials::SecretStore;
use crate::oauth::{Tokens, exchange_at, pending_login};
use mail_core::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

// A refresh and an explicit reconnect may both update a chunked keyring entry.
static CREDENTIAL_UPDATE: Mutex<()> = Mutex::new(());

const MAIL: &str = "https://mail.google.com/";
const EVENTS: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
/// Lists the calendars the account owns or subscribes to; without it only `primary` is readable.
const CALENDARS: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const PROFILE: &str = "https://gmail.googleapis.com/gmail/v1/users/me/profile";
const CALENDAR_API: &str = "https://www.googleapis.com/calendar/v3";

#[derive(Deserialize, Serialize)]
struct DesktopClient {
    client_id: String,
    client_secret: String,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Grant {
    client: DesktopClient,
    pub tokens: Tokens,
}

fn read_client_file(path: &Path) -> Result<DesktopClient, SyncError> {
    #[derive(Deserialize)]
    struct Download {
        installed: DesktopClient,
    }
    let file = std::fs::File::open(path)?;
    serde_json::from_reader::<_, Download>(file)
        .map(|d| d.installed)
        .map_err(|_| {
            SyncError::Auth(
                tr(
                    "请选择 Google 桌面应用的 OAuth JSON 文件",
                    "Choose a Google Desktop app OAuth JSON file",
                )
                .into(),
            )
        })
}

pub(crate) fn credential_key(address: &str) -> String {
    format!("google:{}", address.trim().to_ascii_lowercase())
}

fn granted(tokens: &Tokens, permission: &str) -> bool {
    tokens
        .scope
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .any(|s| s == permission)
}

impl Grant {
    fn load(store: &dyn SecretStore, address: &str) -> Result<Self, SyncError> {
        let json = store.get(&credential_key(address))?.ok_or_else(|| {
            SyncError::Auth(
                tr(
                    "请在邮箱账号设置中填写桌面应用的客户端 ID 和密钥（或选择 JSON）并连接 Google",
                    "Enter your Desktop app client ID and secret (or choose its JSON) and connect Google in Mail accounts",
                )
                .into(),
            )
        })?;
        serde_json::from_str(&json).map_err(|e| SyncError::Credential(e.to_string()))
    }

    pub fn save(&self, store: &dyn SecretStore, address: &str) -> Result<(), SyncError> {
        let _guard = CREDENTIAL_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
        self.write(store, address)
    }

    fn write(&self, store: &dyn SecretStore, address: &str) -> Result<(), SyncError> {
        let json = serde_json::to_string(self).map_err(|e| SyncError::Credential(e.to_string()))?;
        store.set(&credential_key(address), &json)
    }

    pub fn sign_in(
        store: &dyn SecretStore,
        address: &str,
        source: &GoogleClient,
    ) -> Result<Self, SyncError> {
        let client = match source {
            GoogleClient::Saved => {
                let _guard = CREDENTIAL_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
                Self::load(store, address)?.client
            }
            GoogleClient::File(path) => read_client_file(path)?,
            GoogleClient::Manual {
                client_id,
                client_secret,
            } => DesktopClient {
                client_id: client_id.trim().to_owned(),
                client_secret: client_secret.trim().to_owned(),
            },
        };
        let scopes = format!("{MAIL} {EVENTS} {CALENDARS}");
        let login = pending_login(
            AUTHORIZE,
            "127.0.0.1",
            &client.client_id,
            &scopes,
            &[
                ("access_type", "offline"),
                ("prompt", "consent"),
                ("login_hint", address),
            ],
        )?;
        webbrowser::open(&login.authorize_url).map_err(|e| SyncError::Auth(e.to_string()))?;
        let code = login.wait_for_code(Duration::from_secs(300))?;
        let tokens = exchange_at(
            TOKEN,
            &[
                ("client_id", &client.client_id),
                ("client_secret", &client.client_secret),
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &login.redirect_uri),
                ("code_verifier", &login.pkce.verifier),
            ],
            None,
        )?;
        verify_mailbox(&tokens, address, PROFILE)?;
        Ok(Self { client, tokens })
    }

    pub fn saved_tokens(store: &dyn SecretStore, address: &str) -> Result<Tokens, SyncError> {
        let _guard = CREDENTIAL_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
        let mut grant = Self::load(store, address)?;
        if grant.tokens.is_expired() {
            grant.refresh(TOKEN)?;
            grant.write(store, address)?;
        }
        Ok(grant.tokens)
    }

    fn refresh(&mut self, endpoint: &str) -> Result<(), SyncError> {
        let mut tokens = exchange_at(
            endpoint,
            &[
                ("client_id", &self.client.client_id),
                ("client_secret", &self.client.client_secret),
                ("grant_type", "refresh_token"),
                ("refresh_token", &self.tokens.refresh_token),
            ],
            Some(&self.tokens.refresh_token),
        )?;
        if tokens.scope.is_none() {
            tokens.scope = self.tokens.scope.clone();
        }
        self.tokens = tokens;
        Ok(())
    }
}

fn get_json(
    request: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    token: &str,
) -> Result<Value, SyncError> {
    let mut res = request
        .header("Authorization", format!("Bearer {token}"))
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .call()
        .map_err(|e| {
            SyncError::Network(mail_core::t!(
                "Google API 请求失败：{e}",
                "Google API request failed: {e}"
            ))
        })?;
    let status = res.status().as_u16();
    let body: Value = res
        .body_mut()
        .read_json()
        .map_err(|e| SyncError::Protocol(e.to_string()))?;
    if status != 200 {
        let reason = body["error"]["message"].as_str().unwrap_or("Google API");
        return Err(SyncError::Protocol(format!("HTTP {status}: {reason}")));
    }
    Ok(body)
}

fn verify_mailbox(tokens: &Tokens, address: &str, endpoint: &str) -> Result<(), SyncError> {
    if !granted(tokens, MAIL) {
        return Err(SyncError::Auth(
            tr(
                "连接邮箱需要同意 Gmail 访问权限",
                "Grant Gmail access to connect the mailbox",
            )
            .into(),
        ));
    }
    let profile = get_json(ureq::get(endpoint), &tokens.access_token)?;
    if !profile["emailAddress"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(address))
    {
        return Err(SyncError::Auth(
            tr(
                "登录的 Google 邮箱与设置的地址不一致",
                "The signed-in Google mailbox does not match the account address",
            )
            .into(),
        ));
    }
    Ok(())
}

/// Reads every calendar in the account's calendar list (owned, shared and subscribed ones the
/// account can read in full). Grants made before the calendar-list permission was requested can
/// only read `primary`, until the account is reconnected.
pub(crate) fn calendar(
    tokens: &Tokens,
    from: i64,
    to: i64,
) -> Result<Vec<CalendarEvent>, SyncError> {
    read_calendars(CALENDAR_API, tokens, from, to)
}

fn calendar_ids(base: &str, tokens: &Tokens) -> Result<Vec<String>, SyncError> {
    if !granted(tokens, CALENDARS) {
        return Ok(vec!["primary".into()]);
    }
    let mut ids = Vec::new();
    let mut page_token = String::new();
    let mut seen = HashSet::new();
    loop {
        let mut request = ureq::get(format!("{base}/users/me/calendarList"))
            // freeBusyReader calendars only expose busy blocks without titles.
            .query("minAccessRole", "reader")
            .query("fields", "nextPageToken,items(id,primary,deleted)");
        if !page_token.is_empty() {
            request = request.query("pageToken", &page_token);
        }
        let page = get_json(request, &tokens.access_token)?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| SyncError::Protocol("Missing Google calendar list items".into()))?;
        for item in items {
            if item["deleted"] == true {
                continue;
            }
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            // `primary` keeps its alias so cached event IDs stay stable.
            let id = if item["primary"] == true {
                "primary"
            } else {
                id
            };
            if !ids.iter().any(|known| known == id) {
                ids.push(id.to_owned());
            }
        }
        let Some(next) = page["nextPageToken"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        if !seen.insert(next.to_owned()) {
            return Err(SyncError::Protocol(
                "Repeated Google calendar list page token".into(),
            ));
        }
        page_token = next.to_owned();
    }
    if !ids.iter().any(|id| id == "primary") {
        ids.insert(0, "primary".into());
    }
    Ok(ids)
}

fn read_calendars(
    base: &str,
    tokens: &Tokens,
    from: i64,
    to: i64,
) -> Result<Vec<CalendarEvent>, SyncError> {
    if !granted(tokens, EVENTS) {
        return Err(SyncError::Auth(
            tr(
                "请在邮箱账号设置中重新连接 Google 并允许读取日历",
                "Reconnect Google in Mail accounts and grant calendar access",
            )
            .into(),
        ));
    }
    let mut events = Vec::new();
    for id in calendar_ids(base, tokens)? {
        // Calendar IDs such as `en.usa#holiday@group.v.calendar.google.com` need escaping.
        let path = percent_encoding::utf8_percent_encode(&id, percent_encoding::NON_ALPHANUMERIC);
        match read_events(&format!("{base}/calendars/{path}/events"), tokens, from, to) {
            Ok(list) if id == "primary" => events.extend(list),
            Ok(list) => events.extend(list.into_iter().map(|mut e| {
                // The same event ID can appear in several calendars.
                e.id = format!("{id}/{}", e.id);
                e
            })),
            Err(e) if id == "primary" => return Err(e),
            // A shared or subscribed calendar that cannot be read must not hide the others.
            Err(_) => {}
        }
    }
    events.sort_by_key(|e| (e.start, e.end));
    Ok(events)
}

fn read_events(
    endpoint: &str,
    tokens: &Tokens,
    from: i64,
    to: i64,
) -> Result<Vec<CalendarEvent>, SyncError> {
    let mut events = Vec::new();
    let mut page_token = String::new();
    let mut seen = HashSet::new();
    loop {
        let mut request = ureq::get(endpoint)
            .query("timeMin", iso(from))
            .query("timeMax", iso(to))
            .query("singleEvents", "true")
            .query("timeZone", "UTC")
            .query("orderBy", "startTime")
            .query("fields", "nextPageToken,items(id,summary,start,end,status,location,organizer(displayName,email),transparency)");
        if !page_token.is_empty() {
            request = request.query("pageToken", &page_token);
        }
        let page = get_json(request, &tokens.access_token)?;
        let items = page["items"]
            .as_array()
            .ok_or_else(|| SyncError::Protocol("Missing Google Calendar items".into()))?;
        events.extend(items.iter().filter_map(parse_event));
        let Some(next) = page["nextPageToken"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        if !seen.insert(next.to_owned()) {
            return Err(SyncError::Protocol(
                "Repeated Google Calendar page token".into(),
            ));
        }
        page_token = next.to_owned();
    }
    Ok(events)
}

fn event_time(value: &Value) -> Option<i64> {
    let text = if let Some(date) = value["date"].as_str() {
        format!("{date}T00:00:00Z")
    } else {
        value["dateTime"].as_str()?.to_owned()
    };
    Some(
        OffsetDateTime::parse(&text, &Rfc3339)
            .ok()?
            .unix_timestamp(),
    )
}

fn parse_event(item: &Value) -> Option<CalendarEvent> {
    Some(CalendarEvent {
        id: item["id"].as_str()?.into(),
        subject: item["summary"]
            .as_str()
            .unwrap_or(tr("（无主题）", "(no subject)"))
            .into(),
        start: event_time(&item["start"])?,
        end: event_time(&item["end"])?,
        all_day: item["start"]["date"].is_string(),
        organizer: item["organizer"]["displayName"]
            .as_str()
            .or(item["organizer"]["email"].as_str())
            .unwrap_or_default()
            .into(),
        location: item["location"].as_str().unwrap_or_default().into(),
        cancelled: item["status"] == "cancelled",
        show_as: if item["transparency"] == "transparent" {
            "free"
        } else if item["status"] == "tentative" {
            "tentative"
        } else {
            "busy"
        }
        .into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::{MemoryStore, forget};
    use crate::gmail::{GmailConfig, send_gmail, sync_gmail_to_dir};
    use mock_servers::{GOOGLE_ACCESS_TOKEN, Mailbox, imap, smtp};
    use serde_json::json;
    use tiny_http::{Response, Server};

    const USER: &str = "lin@example.com";

    fn tokens() -> Tokens {
        Tokens {
            access_token: GOOGLE_ACCESS_TOKEN.into(),
            refresh_token: "offline".into(),
            expires_at: u64::MAX,
            scope: Some(format!("{MAIL} {EVENTS} {CALENDARS}")),
        }
    }

    /// Answers `count` Calendar API requests by path; returns the paths requested.
    fn calendar_server(count: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", server.server_addr());
        let thread = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..count {
                let request = server
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                let url = request.url().to_owned();
                let path = url.split('?').next().unwrap().to_owned();
                let event = |id: &str, day: &str| json!({"id":id,"summary":id,"start":{"dateTime":format!("2026-12-{day}T09:00:00Z")},"end":{"dateTime":format!("2026-12-{day}T10:00:00Z")}});
                let (status, reply) = match path.as_str() {
                    "/users/me/calendarList" => {
                        assert!(url.contains("minAccessRole=reader"));
                        (
                            200,
                            json!({"items":[
                                {"id":"lin@example.com","primary":true},
                                {"id":"en.usa#holiday@group.v.calendar.google.com"},
                                {"id":"gone@group.calendar.google.com","deleted":true},
                                {"id":"locked@group.calendar.google.com"},
                            ]}),
                        )
                    }
                    "/calendars/primary/events" => (200, json!({"items":[event("standup","03")]})),
                    "/calendars/en%2Eusa%23holiday%40group%2Ev%2Ecalendar%2Egoogle%2Ecom/events" => {
                        (200, json!({"items":[event("holiday","01")]}))
                    }
                    _ => (403, json!({"error":{"message":"Forbidden"}})),
                };
                paths.push(path);
                request
                    .respond(Response::from_string(reply.to_string()).with_status_code(status))
                    .unwrap();
            }
            paths
        });
        (endpoint, thread)
    }

    #[test]
    fn reads_every_listed_calendar_and_skips_unreadable_ones() {
        let (endpoint, thread) = calendar_server(4);
        let events = read_calendars(&endpoint, &tokens(), 0, 1_900_000_000).unwrap();
        let ids: Vec<_> = events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "en.usa#holiday@group.v.calendar.google.com/holiday",
                "standup"
            ]
        );
        let paths = thread.join().unwrap();
        assert!(!paths.iter().any(|p| p.contains("gone")), "{paths:?}");
        assert!(paths.iter().any(|p| p.contains("locked")), "{paths:?}");
    }

    #[test]
    fn older_grants_without_the_calendar_list_read_primary() {
        let (endpoint, thread) = calendar_server(1);
        let mut tokens = tokens();
        tokens.scope = Some(format!("{MAIL} {EVENTS}"));
        let events = read_calendars(&endpoint, &tokens, 0, 1_900_000_000).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(thread.join().unwrap(), ["/calendars/primary/events"]);
    }

    #[test]
    fn one_grant_authenticates_imap_and_smtp() {
        let mailbox = Mailbox::new(USER, "Lin");
        let imap = imap::start(mailbox.clone(), "127.0.0.1:0").unwrap();
        let smtp = smtp::start(mailbox, "127.0.0.1:0").unwrap();
        let mut config = GmailConfig::plain("127.0.0.1", imap.port, smtp.port, USER, "");
        config.google_tokens = Some(tokens());
        let message = b"From: lin@example.com\r\nTo: sam@example.com\r\nSubject: Hello\r\n\r\nHi";
        send_gmail(&config, USER, &["sam@example.com".into()], message).unwrap();
        assert_eq!(smtp.sent().len(), 1);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            sync_gmail_to_dir(&config, dir.path()).unwrap().downloaded,
            1
        );
    }

    #[test]
    fn refresh_retains_offline_access_and_permissions_and_reads_calendar_pages() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", server.server_addr());
        let thread = std::thread::spawn(move || {
            for step in 0..4 {
                let mut request = server
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                let reply = if step == 0 {
                    let mut form = String::new();
                    request.as_reader().read_to_string(&mut form).unwrap();
                    assert!(
                        form.contains("grant_type=refresh_token")
                            && form.contains("refresh_token=offline")
                    );
                    json!({"access_token":"fresh","expires_in":3600})
                } else {
                    assert!(
                        request
                            .headers()
                            .iter()
                            .any(|h| h.field.equiv("Authorization") && h.value == "Bearer fresh")
                    );
                    match step {
                        1 => json!({"emailAddress":USER}),
                        2 => {
                            assert!(
                                request.url().contains("singleEvents=true")
                                    && request.url().contains("timeMin=")
                            );
                            json!({"items":[{"id":"a","start":{"date":"2026-03-01"},"end":{"date":"2026-03-03"}}],"nextPageToken":"a+b"})
                        }
                        _ => {
                            assert!(request.url().contains("pageToken=a%2Bb"));
                            json!({"items":[{"id":"b","summary":"Call","start":{"dateTime":"2026-03-03T10:00:00+02:00"},"end":{"dateTime":"2026-03-03T10:30:00+02:00"}}]})
                        }
                    }
                };
                request
                    .respond(Response::from_string(reply.to_string()))
                    .unwrap();
            }
        });
        let mut grant = Grant {
            client: DesktopClient {
                client_id: "desktop".into(),
                client_secret: "client".into(),
            },
            tokens: tokens(),
        };
        grant.refresh(&endpoint).unwrap();
        assert_eq!(grant.tokens.refresh_token, "offline");
        let store = MemoryStore::default();
        grant.save(&store, USER).unwrap();
        let saved = Grant::saved_tokens(&store, USER).unwrap();
        verify_mailbox(&saved, USER, &endpoint).unwrap();
        let events = read_events(&endpoint, &saved, 0, 1800000000).unwrap();
        assert_eq!(events.len(), 2);
        assert!(events[0].all_day);
        assert_eq!(events[0].end - events[0].start, 172800);
        assert_eq!(iso(events[1].start), "2026-03-03T08:00:00Z");
        forget(&store, USER).unwrap();
        assert!(Grant::load(&store, USER).is_err());
        thread.join().unwrap();
    }

    #[test]
    fn mail_only_consent_reports_missing_calendar_permission() {
        let mut tokens = tokens();
        tokens.scope = Some(MAIL.into());
        assert!(matches!(calendar(&tokens, 0, 1), Err(SyncError::Auth(_))));
    }
}
