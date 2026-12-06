//! Google desktop authorization, Gmail identity and calendars: reads every calendar in the
//! account's calendar list, adds events to the primary calendar, and updates or deletes events
//! in the calendar they belong to.
use crate::SyncError;
use crate::account::GoogleClient;
use crate::calendar::{CalendarEvent, CalendarInfo, NewEvent, iso};
use crate::credentials::SecretStore;
use crate::oauth::{Tokens, exchange_at, pending_login};
use mail_core::i18n::tr;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

// A refresh and an explicit reconnect may both update a chunked keyring entry.
static CREDENTIAL_UPDATE: Mutex<()> = Mutex::new(());

const MAIL: &str = "https://mail.google.com/";
/// Read-only events, requested by grants made before events could be added from mail.
const EVENTS: &str = "https://www.googleapis.com/auth/calendar.events.readonly";
/// Read and write events (no access to calendar settings or sharing).
const EVENTS_WRITE: &str = "https://www.googleapis.com/auth/calendar.events";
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
        let scopes = format!("{MAIL} {EVENTS_WRITE} {CALENDARS}");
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

/// The calendars in the account's calendar list (owned, shared and subscribed ones the account
/// can read in full), primary first. Grants made before the calendar-list permission was
/// requested only see `primary`, until the account is reconnected.
pub(crate) fn calendar_list(tokens: &Tokens) -> Result<Vec<CalendarInfo>, SyncError> {
    calendar_list_at(CALENDAR_API, tokens)
}

/// Reads the given calendars (IDs from [`calendar_list`]).
pub(crate) fn calendar(
    tokens: &Tokens,
    calendars: &[String],
    from: i64,
    to: i64,
) -> Result<Vec<CalendarEvent>, SyncError> {
    read_calendars(CALENDAR_API, tokens, calendars, from, to)
}

fn primary_only(tokens: &Tokens) -> CalendarInfo {
    CalendarInfo {
        id: "primary".into(),
        name: tr("主日历", "Primary calendar").into(),
        color: String::new(),
        primary: true,
        writable: granted(tokens, EVENTS_WRITE),
    }
}

fn calendar_list_at(base: &str, tokens: &Tokens) -> Result<Vec<CalendarInfo>, SyncError> {
    if !granted(tokens, EVENTS) && !granted(tokens, EVENTS_WRITE) {
        return Err(no_read_permission());
    }
    if !granted(tokens, CALENDARS) {
        return Ok(vec![primary_only(tokens)]);
    }
    let can_write = granted(tokens, EVENTS_WRITE);
    let mut list: Vec<CalendarInfo> = Vec::new();
    let mut page_token = String::new();
    let mut seen = HashSet::new();
    loop {
        let mut request = ureq::get(format!("{base}/users/me/calendarList"))
            // freeBusyReader calendars only expose busy blocks without titles.
            .query("minAccessRole", "reader")
            .query(
                "fields",
                "nextPageToken,items(id,summary,summaryOverride,backgroundColor,accessRole,primary,deleted)",
            );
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
            let primary = item["primary"] == true;
            // `primary` keeps its alias so cached event IDs stay stable.
            let id = if primary { "primary" } else { id };
            if list.iter().any(|known| known.id == id) {
                continue;
            }
            let name = item["summaryOverride"]
                .as_str()
                .or(item["summary"].as_str())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(id);
            list.push(CalendarInfo {
                id: id.to_owned(),
                name: name.to_owned(),
                color: item["backgroundColor"]
                    .as_str()
                    .filter(|c| c.starts_with('#'))
                    .unwrap_or_default()
                    .to_owned(),
                primary,
                writable: can_write
                    && matches!(item["accessRole"].as_str(), Some("owner" | "writer")),
            });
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
    if !list.iter().any(|c| c.primary) {
        list.insert(0, primary_only(tokens));
    }
    list.sort_by_key(|c| !c.primary);
    Ok(list)
}

fn no_read_permission() -> SyncError {
    SyncError::Auth(
        tr(
            "请在邮箱账号设置中重新连接 Google 并允许读取日历",
            "Reconnect Google in Mail accounts and grant calendar access",
        )
        .into(),
    )
}

fn read_calendars(
    base: &str,
    tokens: &Tokens,
    calendars: &[String],
    from: i64,
    to: i64,
) -> Result<Vec<CalendarEvent>, SyncError> {
    if !granted(tokens, EVENTS) && !granted(tokens, EVENTS_WRITE) {
        return Err(no_read_permission());
    }
    let mut events = Vec::new();
    for id in calendars {
        // Calendar IDs such as `en.usa#holiday@group.v.calendar.google.com` need escaping.
        let path = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
        match read_events(&format!("{base}/calendars/{path}/events"), tokens, from, to) {
            Ok(list) => events.extend(list.into_iter().map(|mut e| {
                // The same event ID can appear in several calendars.
                if id != "primary" {
                    e.id = format!("{id}/{}", e.id);
                }
                e.calendar = id.clone();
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

/// Adds an event to a calendar (the primary one when `calendar` is None). The event ID is
/// derived from `uid`, so adding the same event again updates it (and restores it if it was
/// deleted) instead of creating a copy.
pub(crate) fn create_event(
    tokens: &Tokens,
    calendar: Option<&str>,
    event: &NewEvent,
) -> Result<CalendarEvent, SyncError> {
    create_event_at(CALENDAR_API, tokens, calendar, event)
}

fn create_event_at(
    base: &str,
    tokens: &Tokens,
    calendar: Option<&str>,
    event: &NewEvent,
) -> Result<CalendarEvent, SyncError> {
    if !granted(tokens, EVENTS_WRITE) {
        return Err(write_denied());
    }
    let calendar = calendar.unwrap_or("primary");
    let id = event_id(&event.uid);
    let body = google_event(event, &id);
    let events = format!(
        "{base}/calendars/{}/events",
        percent_encoding::utf8_percent_encode(calendar, percent_encoding::NON_ALPHANUMERIC)
    );
    let (mut status, mut reply) = send_json(ureq::post(&events), &tokens.access_token, &body)?;
    if status == 409 {
        // Added before (possibly deleted since): write it again under the same ID.
        (status, reply) = send_json(
            ureq::put(format!("{events}/{id}")),
            &tokens.access_token,
            &body,
        )?;
    }
    if !(200..300).contains(&status) {
        let reason = reply["error"]["message"].as_str().unwrap_or("Google API");
        return Err(SyncError::Protocol(mail_core::t!(
            "加入日历失败（HTTP {status}：{reason}）",
            "Adding the event failed (HTTP {status}: {reason})"
        )));
    }
    let mut created = parse_event(&reply).unwrap_or_else(|| CalendarEvent {
        id,
        subject: event.subject.clone(),
        start: event.start,
        end: event.end,
        all_day: event.all_day,
        location: event.location.clone(),
        organizer: String::new(),
        show_as: String::new(),
        cancelled: false,
        calendar: String::new(),
    });
    if calendar != "primary" {
        created.id = format!("{calendar}/{}", created.id);
    }
    created.calendar = calendar.to_owned();
    Ok(created)
}

fn write_denied() -> SyncError {
    SyncError::Auth(
        tr(
            "此账号尚未授权写入日历，请在“设置 › 邮箱账号”中重新连接",
            "This account hasn't allowed adding calendar events yet. Reconnect it in Settings › Mail accounts",
        )
        .into(),
    )
}

/// The calendar and event IDs behind a cached event ID: events outside `primary` are cached as
/// `{calendar}/{event}` (see [`read_calendars`]), both percent-encoded for the URL.
fn event_url(base: &str, id: &str) -> (String, Option<String>) {
    let (calendar, event) = match id.split_once('/') {
        Some((calendar, event)) => (calendar, event),
        None => ("primary", id),
    };
    let encode = |s: &str| {
        percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    (
        format!(
            "{base}/calendars/{}/events/{}",
            encode(calendar),
            encode(event)
        ),
        (calendar != "primary").then(|| calendar.to_owned()),
    )
}

/// Changes the title, time and location of an event (notes only when given), in whichever
/// calendar it belongs to. Returns the saved event under the same cached ID form.
pub(crate) fn update_event(
    tokens: &Tokens,
    id: &str,
    event: &NewEvent,
) -> Result<CalendarEvent, SyncError> {
    update_event_at(CALENDAR_API, tokens, id, event)
}

fn update_event_at(
    base: &str,
    tokens: &Tokens,
    id: &str,
    event: &NewEvent,
) -> Result<CalendarEvent, SyncError> {
    if !granted(tokens, EVENTS_WRITE) {
        return Err(write_denied());
    }
    let (url, calendar) = event_url(base, id);
    let mut body = google_event(event, "");
    if let Some(fields) = body.as_object_mut() {
        fields.remove("id");
        fields.remove("status");
    }
    // An empty location clears the old one.
    body["location"] = json!(event.location.trim());
    let (status, reply) = send_json(ureq::patch(&url), &tokens.access_token, &body)?;
    match status {
        200..300 => {}
        401 | 403 => {
            let reason = reply["error"]["message"].as_str().unwrap_or("Forbidden");
            return Err(SyncError::Protocol(mail_core::t!(
                "无法修改这项日程（{reason}）。只读或订阅的日历不能修改",
                "Could not change this event ({reason}). Read-only and subscribed calendars can't be changed"
            )));
        }
        404 | 410 => {
            return Err(SyncError::Protocol(
                tr(
                    "这项日程已不在日历中，请刷新后重试",
                    "This event is no longer in the calendar. Refresh and try again",
                )
                .into(),
            ));
        }
        _ => {
            let reason = reply["error"]["message"].as_str().unwrap_or("Google API");
            return Err(SyncError::Protocol(mail_core::t!(
                "修改日程失败（HTTP {status}：{reason}）",
                "Could not update the event (HTTP {status}: {reason})"
            )));
        }
    }
    let mut saved = parse_event(&reply).unwrap_or_else(|| CalendarEvent {
        id: id.rsplit('/').next().unwrap_or(id).to_owned(),
        subject: event.subject.clone(),
        start: event.start,
        end: event.end,
        all_day: event.all_day,
        location: event.location.clone(),
        organizer: String::new(),
        show_as: String::new(),
        cancelled: false,
        calendar: String::new(),
    });
    match calendar {
        Some(calendar) => {
            saved.id = format!("{calendar}/{}", saved.id);
            saved.calendar = calendar;
        }
        None => saved.calendar = "primary".into(),
    }
    Ok(saved)
}

/// Deletes an event from the calendar it belongs to; one that is already gone counts as deleted.
pub(crate) fn delete_event(tokens: &Tokens, id: &str) -> Result<(), SyncError> {
    delete_event_at(CALENDAR_API, tokens, id)
}

fn delete_event_at(base: &str, tokens: &Tokens, id: &str) -> Result<(), SyncError> {
    if !granted(tokens, EVENTS_WRITE) {
        return Err(write_denied());
    }
    let (url, _) = event_url(base, id);
    let mut res = ureq::delete(&url)
        .header("Authorization", format!("Bearer {}", tokens.access_token))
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
    if matches!(status, 200..300 | 404 | 410) {
        return Ok(());
    }
    let reply: Value = res.body_mut().read_json().unwrap_or(Value::Null);
    let reason = reply["error"]["message"].as_str().unwrap_or("Google API");
    Err(SyncError::Protocol(mail_core::t!(
        "删除日程失败（HTTP {status}：{reason}）",
        "Could not delete the event (HTTP {status}: {reason})"
    )))
}

/// Google event IDs use base32hex (`0-9a-v`), 5 to 1024 characters: hex of the UID fits.
fn event_id(uid: &str) -> String {
    let mut id: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    id.truncate(1024);
    while id.len() < 5 {
        id.push('0');
    }
    id
}

fn google_event(event: &NewEvent, id: &str) -> Value {
    let (start, end) = if event.all_day {
        let date = |ts: i64| json!({ "date": &iso(ts)[..10] });
        (date(event.start), date(event.end.max(event.start + 86_400)))
    } else {
        let time = |ts: i64| json!({ "dateTime": iso(ts), "timeZone": "UTC" });
        (time(event.start), time(event.end.max(event.start)))
    };
    let mut body = json!({
        "id": id,
        "status": "confirmed",
        "summary": event.subject,
        "start": start,
        "end": end,
        "transparency": if event.all_day { "transparent" } else { "opaque" },
    });
    if !event.location.trim().is_empty() {
        body["location"] = json!(event.location.trim());
    }
    if !event.description.trim().is_empty() {
        body["description"] = json!(event.description.trim());
    }
    body
}

fn send_json(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    token: &str,
    body: &Value,
) -> Result<(u16, Value), SyncError> {
    let mut res = request
        .header("Authorization", format!("Bearer {token}"))
        .config()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .send_json(body)
        .map_err(|e| {
            SyncError::Network(mail_core::t!(
                "Google API 请求失败：{e}",
                "Google API request failed: {e}"
            ))
        })?;
    let status = res.status().as_u16();
    let reply = res.body_mut().read_json().unwrap_or(Value::Null);
    Ok((status, reply))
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
        calendar: String::new(),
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
            scope: Some(format!("{MAIL} {EVENTS_WRITE} {CALENDARS}")),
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
                                {"id":"lin@example.com","primary":true,"summary":"lin@example.com","accessRole":"owner","backgroundColor":"#9fe1e7"},
                                {"id":"en.usa#holiday@group.v.calendar.google.com","summary":"Holidays in United States","accessRole":"reader"},
                                {"id":"gone@group.calendar.google.com","deleted":true},
                                {"id":"locked@group.calendar.google.com","summary":"Team","summaryOverride":"My team","accessRole":"writer"},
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
    fn lists_calendars_reads_the_chosen_ones_and_skips_unreadable_ones() {
        let (endpoint, thread) = calendar_server(4);
        let list = calendar_list_at(&endpoint, &tokens()).unwrap();
        let summary: Vec<_> = list
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str(), c.primary, c.writable))
            .collect();
        assert_eq!(
            summary,
            [
                ("primary", "lin@example.com", true, true),
                (
                    "en.usa#holiday@group.v.calendar.google.com",
                    "Holidays in United States",
                    false,
                    false
                ),
                ("locked@group.calendar.google.com", "My team", false, true),
            ]
        );
        assert_eq!(list[0].color, "#9fe1e7");
        let ids: Vec<String> = list.iter().map(|c| c.id.clone()).collect();
        let events = read_calendars(&endpoint, &tokens(), &ids, 0, 1_900_000_000).unwrap();
        let found: Vec<_> = events
            .iter()
            .map(|e| (e.id.as_str(), e.calendar.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "en.usa#holiday@group.v.calendar.google.com/holiday",
                    "en.usa#holiday@group.v.calendar.google.com"
                ),
                ("standup", "primary"),
            ]
        );
        let paths = thread.join().unwrap();
        assert!(!paths.iter().any(|p| p.contains("gone")), "{paths:?}");
        assert!(paths.iter().any(|p| p.contains("locked")), "{paths:?}");
    }

    #[test]
    fn reads_only_the_calendars_asked_for() {
        let (endpoint, thread) = calendar_server(1);
        let events =
            read_calendars(&endpoint, &tokens(), &["primary".into()], 0, 1_900_000_000).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(thread.join().unwrap(), ["/calendars/primary/events"]);
    }

    #[test]
    fn older_grants_without_the_calendar_list_see_only_primary() {
        let mut tokens = tokens();
        tokens.scope = Some(format!("{MAIL} {EVENTS}"));
        // No request: without the calendar-list permission only `primary` is known.
        let list = calendar_list_at("http://127.0.0.1:9", &tokens).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].primary && !list[0].writable);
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
    fn adds_events_to_primary_and_rewrites_ones_added_before() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", server.server_addr());
        let thread = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for step in 0..3 {
                let mut request = server
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                let mut text = String::new();
                request.as_reader().read_to_string(&mut text).unwrap();
                let body: Value = serde_json::from_str(&text).unwrap();
                seen.push((
                    request.method().to_string(),
                    request.url().to_owned(),
                    body.clone(),
                ));
                // The second POST finds the ID taken (an earlier add, since deleted).
                let status = if step == 1 { 409 } else { 200 };
                let reply = if status == 409 {
                    json!({"error":{"message":"duplicate"}})
                } else {
                    body
                };
                request
                    .respond(Response::from_string(reply.to_string()).with_status_code(status))
                    .unwrap();
            }
            seen
        });
        let start = 1_796_000_000 / 86_400 * 86_400 + 9 * 3600;
        let mut event = NewEvent {
            uid: "abc@letterdesk".into(),
            subject: "Pilot call".into(),
            start,
            end: start + 1800,
            all_day: false,
            location: "Room 4".into(),
            description: "From the email".into(),
        };
        let timed = create_event_at(&endpoint, &tokens(), None, &event).unwrap();
        assert_eq!(timed.calendar, "primary");
        assert_eq!((timed.start, timed.end), (start, start + 1800));
        assert_eq!(timed.id, event_id("abc@letterdesk"));
        assert!(
            timed
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'v').contains(&b))
        );
        event.all_day = true;
        event.start = start / 86_400 * 86_400;
        event.end = event.start;
        // Into another calendar: the cached ID names the calendar.
        let team = "team@group.calendar.google.com";
        let day = create_event_at(&endpoint, &tokens(), Some(team), &event).unwrap();
        assert!(day.all_day);
        assert_eq!(day.end - day.start, 86_400);
        assert_eq!(day.calendar, team);
        assert_eq!(day.id, format!("{team}/{}", timed.id));
        let seen = thread.join().unwrap();
        assert_eq!(seen[0].0, "POST");
        assert_eq!(seen[0].1, "/calendars/primary/events");
        assert_eq!(seen[0].2["start"]["timeZone"], "UTC");
        assert_eq!(seen[0].2["location"], "Room 4");
        assert_eq!(seen[2].0, "PUT");
        assert_eq!(
            seen[1].1,
            "/calendars/team%40group%2Ecalendar%2Egoogle%2Ecom/events"
        );
        assert_eq!(
            seen[2].1,
            format!(
                "/calendars/team%40group%2Ecalendar%2Egoogle%2Ecom/events/{}",
                timed.id
            )
        );
        assert_eq!(seen[2].2["status"], "confirmed");
        assert_eq!(seen[2].2["end"]["date"], &iso(event.start + 86_400)[..10]);

        // Grants from before events could be added stay read-only until reconnected.
        let mut old = tokens();
        old.scope = Some(format!("{MAIL} {EVENTS} {CALENDARS}"));
        assert!(matches!(
            create_event_at(&endpoint, &old, None, &event),
            Err(SyncError::Auth(_))
        ));
    }

    #[test]
    fn updates_and_deletes_events_in_the_calendar_they_belong_to() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", server.server_addr());
        let thread = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for step in 0..4 {
                let mut request = server
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap();
                let mut text = String::new();
                request.as_reader().read_to_string(&mut text).unwrap();
                let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                seen.push((
                    request.method().to_string(),
                    request.url().to_owned(),
                    body.clone(),
                ));
                let (status, reply) = match step {
                    0 => {
                        let mut reply = body;
                        reply["id"] = json!("ev1");
                        (200, reply)
                    }
                    1 => (204, Value::Null),
                    2 => (
                        410,
                        json!({"error":{"message":"Resource has been deleted"}}),
                    ),
                    _ => (403, json!({"error":{"message":"Forbidden"}})),
                };
                let text = if reply.is_null() {
                    String::new()
                } else {
                    reply.to_string()
                };
                request
                    .respond(Response::from_string(text).with_status_code(status))
                    .unwrap();
            }
            seen
        });
        let start = 1_796_000_000 / 86_400 * 86_400 + 9 * 3600;
        let event = NewEvent {
            uid: String::new(),
            subject: "Moved".into(),
            start,
            end: start + 3600,
            all_day: false,
            location: String::new(),
            description: String::new(),
        };
        let team = "team@group.calendar.google.com";
        let saved = update_event_at(&endpoint, &tokens(), &format!("{team}/ev1"), &event).unwrap();
        assert_eq!(saved.id, format!("{team}/ev1"));
        assert_eq!((saved.start, saved.end), (start, start + 3600));
        delete_event_at(&endpoint, &tokens(), "ev2").unwrap();
        // Already deleted elsewhere.
        delete_event_at(&endpoint, &tokens(), "ev2").unwrap();
        // A read-only calendar refuses changes.
        let err = update_event_at(&endpoint, &tokens(), "holiday/ev3", &event).unwrap_err();
        assert!(err.to_string().contains("Read-only"), "{err}");
        let seen = thread.join().unwrap();
        assert_eq!(seen[0].0, "PATCH");
        assert_eq!(
            seen[0].1,
            "/calendars/team%40group%2Ecalendar%2Egoogle%2Ecom/events/ev1"
        );
        // Clears the location, keeps the notes, and never rewrites the ID or status.
        assert_eq!(seen[0].2["location"], "");
        assert!(seen[0].2.get("description").is_none());
        assert!(seen[0].2.get("id").is_none() && seen[0].2.get("status").is_none());
        assert_eq!(seen[1].0, "DELETE");
        assert_eq!(seen[1].1, "/calendars/primary/events/ev2");
        assert_eq!(seen[3].1, "/calendars/holiday/events/ev3");

        let mut old = tokens();
        old.scope = Some(format!("{MAIL} {EVENTS} {CALENDARS}"));
        assert!(matches!(
            delete_event_at(&endpoint, &old, "ev2"),
            Err(SyncError::Auth(_))
        ));
    }

    #[test]
    fn mail_only_consent_reports_missing_calendar_permission() {
        let mut tokens = tokens();
        tokens.scope = Some(MAIL.into());
        assert!(matches!(calendar_list(&tokens), Err(SyncError::Auth(_))));
        assert!(matches!(
            calendar(&tokens, &["primary".into()], 0, 1),
            Err(SyncError::Auth(_))
        ));
    }
}
