//! Microsoft Graph 邮件同步客户端（同步调用，适合在后台线程中使用）。

use crate::SyncError;
use crate::compose::ReplyDraft;
use crate::oauth::{OutlookConfig, Tokens, refresh};
use crate::send::{SendReport, SendStatus};
use base64::Engine;
use mail_core::InlineImage;
use serde_json::{Value, json};

/// 由 parley 上传的内嵌图片：名称是 `img-` 加 24 位十六进制摘要和扩展名（见 [`InlineImage::file_name`]）。
fn is_pasted_image_name(name: &str) -> bool {
    name.strip_prefix("img-")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(hex, ext)| {
            hex.len() == 24
                && hex.bytes().all(|b| b.is_ascii_hexdigit())
                && matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp")
        })
}

/// Graph 的 ID 是不透明的字符串，作为单个 URL 路径段传送。
fn message_path_id(id: &str) -> percent_encoding::PercentEncode<'_> {
    const ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(id, ESCAPE)
}

/// 令牌没有写入日历的权限（较早连接的账号）或日历不允许修改。
fn calendar_write_denied() -> SyncError {
    SyncError::Auth(
        mail_core::i18n::tr(
            "无法写入这个日历：日历可能是只读的，或账号尚未授权写入日历。需要时请在“设置 › 邮箱账号”中重新连接",
            "Can't write to this calendar. It may be read-only, or the account hasn't allowed calendar changes yet. Reconnect it in Settings › Mail accounts to allow them",
        )
        .into(),
    )
}

/// 首次 delta 查询的地址；`since_days` 有值时只要求这段时间内收到的邮件。
fn delta_start_url(
    graph: &str,
    folder: &str,
    since_days: Option<u32>,
    now: time::OffsetDateTime,
) -> String {
    let mut url = format!(
        "{graph}/v1.0/me/mailFolders/{folder}/messages/delta?$select=id,internetMessageId,subject,isRead,receivedDateTime,changeKey"
    );
    if let Some(days) = since_days {
        let start = now - time::Duration::days(i64::from(days));
        url.push_str(&format!(
            "&$filter=receivedDateTime%20ge%20{:04}-{:02}-{:02}T00:00:00Z",
            start.year(),
            u8::from(start.month()),
            start.day()
        ));
    }
    url
}

/// 一封邮件的摘要（来自 delta 结果）。
#[derive(Debug, Clone, PartialEq)]
pub struct MessageSummary {
    pub etag: Option<String>,
    pub id: String,
    pub internet_message_id: Option<String>,
    pub subject: String,
    pub is_read: Option<bool>,
    pub received: String,
}

/// 一个文件夹自上次同步以来的变化。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FolderChanges {
    /// 新增或有变化的邮件。
    pub upserted: Vec<MessageSummary>,
    /// 已删除的邮件 id。
    pub removed: Vec<String>,
    /// 下次增量同步的起点。
    pub delta_link: String,
}

pub struct OutlookClient {
    config: OutlookConfig,
    tokens: Tokens,
    agent: ureq::Agent,
    page_size: usize,
}

impl OutlookClient {
    pub fn new(config: OutlookConfig, tokens: Tokens) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            config,
            tokens,
            agent,
            page_size: 50,
        }
    }

    /// 每页条数（`Prefer: odata.maxpagesize`）。
    pub fn with_page_size(mut self, n: usize) -> Self {
        self.page_size = n.max(1);
        self
    }

    /// 当前令牌。刷新后会变化，调用方需要保存。
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    fn refresh_tokens(&mut self) -> Result<(), SyncError> {
        self.tokens = refresh(&self.config, &self.tokens)?;
        Ok(())
    }

    /// GET 请求；访问令牌过期（或返回 401）时刷新一次再重试。
    fn get(&mut self, url: &str) -> Result<ureq::http::Response<ureq::Body>, SyncError> {
        if self.tokens.is_expired() {
            self.refresh_tokens()?;
        }
        for attempt in 0..2 {
            let res = self
                .agent
                .get(url)
                .header(
                    "Authorization",
                    &format!("Bearer {}", self.tokens.access_token),
                )
                // 日历时间按 UTC 返回，由界面换算为本地时间；邮件的时间字段本来就是 UTC。
                .header(
                    "Prefer",
                    &format!(
                        "odata.maxpagesize={}, outlook.timezone=\"UTC\"",
                        self.page_size
                    ),
                )
                .call()
                .map_err(|e| SyncError::Network(e.to_string()))?;
            if res.status().as_u16() == 401 && attempt == 0 {
                self.refresh_tokens()?;
                continue;
            }
            return Ok(res);
        }
        unreachable!()
    }

    fn get_json(&mut self, url: &str) -> Result<Value, SyncError> {
        let mut res = self.get(url)?;
        let status = res.status().as_u16();
        let body: Value = res
            .body_mut()
            .read_json()
            .map_err(|e| SyncError::Protocol(e.to_string()))?;
        if status != 200 {
            let code = body["error"]["code"].as_str().unwrap_or("unknown");
            return Err(SyncError::Protocol(mail_core::t!(
                "Graph 返回 {status}：{code}",
                "Graph returned {status}: {code}"
            )));
        }
        Ok(body)
    }

    /// 当前用户的 (显示名, 邮箱地址)。
    pub fn me(&mut self) -> Result<(String, String), SyncError> {
        let url = format!("{}/v1.0/me", self.config.graph);
        let me = self.get_json(&url)?;
        let mail = me["mail"]
            .as_str()
            .or(me["userPrincipalName"].as_str())
            .unwrap_or_default();
        Ok((
            me["displayName"].as_str().unwrap_or_default().to_string(),
            mail.to_string(),
        ))
    }

    /// 增量同步一个文件夹（`inbox`、`sentitems`、`drafts`）。
    /// `delta_link` 为上次返回的值；为空时做首次同步，只取最近 `since_days` 天的邮件，
    /// 之后的 delta 链接会沿用同一个时间范围。
    pub fn sync_folder(
        &mut self,
        folder: &str,
        delta_link: Option<&str>,
    ) -> Result<FolderChanges, SyncError> {
        let url = self.folder_url(folder, delta_link);
        self.follow_delta(url)
    }

    fn folder_url(&self, folder: &str, link: Option<&str>) -> String {
        link.map(str::to_owned).unwrap_or_else(|| {
            delta_start_url(
                &self.config.graph,
                folder,
                self.config.since_days,
                time::OffsetDateTime::now_utc(),
            )
        })
    }

    pub(crate) fn first_sync_page(
        &mut self,
        folder: &str,
        link: Option<&str>,
    ) -> Result<(FolderChanges, Option<String>), SyncError> {
        let url = self.folder_url(folder, link);
        let mut changes = FolderChanges::default();
        let next = self.read_delta_page(&url, &mut changes)?;
        Ok((changes, next))
    }

    /// 不限时间地列出文件夹里的全部邮件，用于恢复旧版本留下的文件名。
    pub fn relist_folder(&mut self, folder: &str) -> Result<FolderChanges, SyncError> {
        let url = delta_start_url(
            &self.config.graph,
            folder,
            None,
            time::OffsetDateTime::now_utc(),
        );
        self.follow_delta(url)
    }

    fn follow_delta(&mut self, mut url: String) -> Result<FolderChanges, SyncError> {
        let mut changes = FolderChanges::default();
        while let Some(next) = self.read_delta_page(&url, &mut changes)? {
            url = next;
        }
        Ok(changes)
    }

    fn read_delta_page(
        &mut self,
        url: &str,
        changes: &mut FolderChanges,
    ) -> Result<Option<String>, SyncError> {
        let page = self.get_json(url)?;
        for item in page["value"].as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            if item.get("@removed").is_some() {
                changes.removed.push(id.to_string());
            } else {
                changes.upserted.push(MessageSummary {
                    etag: item["@odata.etag"]
                        .as_str()
                        .map(String::from)
                        .or_else(|| item["changeKey"].as_str().map(|s| format!("W/\"{s}\""))),
                    id: id.to_string(),
                    internet_message_id: item["internetMessageId"].as_str().map(String::from),
                    subject: item["subject"].as_str().unwrap_or_default().to_string(),
                    is_read: item["isRead"].as_bool(),
                    received: item["receivedDateTime"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                });
            }
        }
        if let Some(next) = page["@odata.nextLink"].as_str() {
            Ok(Some(next.to_string()))
        } else if let Some(delta) = page["@odata.deltaLink"].as_str() {
            changes.delta_link = delta.to_string();
            Ok(None)
        } else {
            Err(SyncError::Protocol(
                mail_core::i18n::tr(
                    "delta 响应既没有 nextLink 也没有 deltaLink",
                    "the delta response has neither nextLink nor deltaLink",
                )
                .into(),
            ))
        }
    }

    /// 账号下的全部日历（默认日历在前）。令牌没有日历权限时返回提示重新连接的错误。
    pub fn calendars(&mut self) -> Result<Vec<crate::calendar::CalendarInfo>, SyncError> {
        let mut url = format!(
            "{}/v1.0/me/calendars?$select=id,name,hexColor,canEdit,isDefaultCalendar",
            self.config.graph
        );
        let mut list = Vec::new();
        loop {
            let page = self.calendar_page(&url)?;
            list.extend(
                page["value"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(crate::calendar::parse_graph_calendar),
            );
            match page["@odata.nextLink"].as_str() {
                Some(next) => url = next.to_owned(),
                None => break,
            }
        }
        list.sort_by_key(|c| !c.primary);
        Ok(list)
    }

    /// 读取日历的一页；401/403 视为没有日历权限。
    fn calendar_page(&mut self, url: &str) -> Result<Value, SyncError> {
        let mut res = self.get(url)?;
        let status = res.status().as_u16();
        let page: Value = res
            .body_mut()
            .read_json()
            .map_err(|e| SyncError::Protocol(e.to_string()))?;
        match status {
            200 => Ok(page),
            401 | 403 => Err(SyncError::Auth(
                mail_core::i18n::tr("此账号尚未授权读取日历，请在“设置 › 邮箱账号”中重新连接", "This account hasn't allowed calendar access yet. Reconnect it in Settings › Mail accounts").into(),
            )),
            _ => {
                let code = page["error"]["code"].as_str().unwrap_or("unknown");
                Err(SyncError::Protocol(mail_core::t!(
                    "读取日历失败（HTTP {status}：{code}）",
                    "Could not read the calendar (HTTP {status}: {code})"
                )))
            }
        }
    }

    /// 读取默认日历中 `[from, to)` 内的事件（展开重复事件），按开始时间排序。
    /// 令牌没有日历权限时返回提示重新连接的错误。
    pub fn calendar_view(
        &mut self,
        from: i64,
        to: i64,
    ) -> Result<Vec<crate::calendar::CalendarEvent>, SyncError> {
        self.calendar_view_in(None, from, to)
    }

    /// 读取某个日历（None 为默认日历）中 `[from, to)` 内的事件，记下所在日历。
    pub fn calendar_view_in(
        &mut self,
        calendar: Option<&str>,
        from: i64,
        to: i64,
    ) -> Result<Vec<crate::calendar::CalendarEvent>, SyncError> {
        use crate::calendar::{iso, parse_event};
        let path = match calendar {
            Some(id) => format!("me/calendars/{}/calendarView", message_path_id(id)),
            None => "me/calendarView".to_owned(),
        };
        let mut url = format!(
            "{}/v1.0/{path}?startDateTime={}&endDateTime={}&$orderby=start/dateTime&$select=id,subject,start,end,isAllDay,location,organizer,showAs,isCancelled",
            self.config.graph,
            iso(from),
            iso(to)
        );
        let mut events = Vec::new();
        loop {
            let page = self.calendar_page(&url)?;
            events.extend(
                page["value"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(parse_event)
                    .map(|mut e| {
                        e.calendar = calendar.unwrap_or_default().to_owned();
                        e
                    }),
            );
            match page["@odata.nextLink"].as_str() {
                Some(next) => url = next.to_owned(),
                None => break,
            }
        }
        events.sort_by_key(|e| (e.start, e.end));
        Ok(events)
    }

    /// 邮箱中是否有这个 well-known 文件夹（部分组织邮箱没有“存档”）。
    pub fn folder_exists(&mut self, folder: &str) -> Result<bool, SyncError> {
        let url = format!(
            "{}/v1.0/me/mailFolders/{folder}?$select=id",
            self.config.graph
        );
        let status = self.get(&url)?.status().as_u16();
        match status {
            200 => Ok(true),
            404 => Ok(false),
            _ => Err(SyncError::Protocol(mail_core::t!(
                "读取文件夹 {folder} 失败（HTTP {status}）",
                "Could not read folder {folder} (HTTP {status})"
            ))),
        }
    }

    /// 把一封邮件移回收件箱。Graph 会给移动后的邮件新的 id，下次同步时按新 id 下载。
    pub fn move_to_inbox(&mut self, id: &str) -> Result<(), SyncError> {
        let url = format!(
            "{}/v1.0/me/messages/{}/move",
            self.config.graph,
            message_path_id(id)
        );
        let (status, body) = self.call("POST", &url, Some(&json!({"destinationId": "inbox"})))?;
        match status {
            200 | 201 => Ok(()),
            404 => Err(SyncError::Protocol(
                mail_core::i18n::tr(
                    "邮件已不在原来的文件夹，请同步后重试",
                    "The message is no longer in its folder. Sync and try again",
                )
                .into(),
            )),
            _ => Err(SyncError::Protocol(mail_core::t!(
                "移回收件箱失败（HTTP {status} {}）",
                "Could not move back to the inbox (HTTP {status} {})",
                body["error"]["code"]
            ))),
        }
    }

    /// 在某个日历（None 为默认日历）中新建一项日程，返回服务端保存的事件。
    /// 令牌没有写入日历的权限时返回提示重新连接的错误。
    pub fn create_event(
        &mut self,
        calendar: Option<&str>,
        event: &crate::calendar::NewEvent,
    ) -> Result<crate::calendar::CalendarEvent, SyncError> {
        use crate::calendar::{CalendarEvent, graph_event, parse_event};
        let url = match calendar {
            Some(id) => format!(
                "{}/v1.0/me/calendars/{}/events",
                self.config.graph,
                message_path_id(id)
            ),
            None => format!("{}/v1.0/me/events", self.config.graph),
        };
        let (status, body) = self.call("POST", &url, Some(&graph_event(event)))?;
        match status {
            200 | 201 => {}
            401 | 403 => return Err(calendar_write_denied()),
            _ => {
                let code = body["error"]["code"].as_str().unwrap_or("unknown");
                return Err(SyncError::Protocol(mail_core::t!(
                    "加入日历失败（HTTP {status}：{code}）",
                    "Adding the event failed (HTTP {status}: {code})"
                )));
            }
        }
        let id = body["id"].as_str().ok_or_else(|| {
            SyncError::Protocol(
                mail_core::i18n::tr(
                    "加入日历的响应中没有事件 id",
                    "The calendar response has no event id",
                )
                .into(),
            )
        })?;
        // 正常情况下响应与请求同为 UTC；万一换了时区，就按请求的时间记录。
        let mut created = parse_event(&body).unwrap_or_else(|| CalendarEvent {
            id: id.to_owned(),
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
        created.calendar = calendar.unwrap_or_default().to_owned();
        Ok(created)
    }

    /// 修改日历中的一项日程（主题、时间、地点），返回服务端保存的事件。
    pub fn update_event(
        &mut self,
        id: &str,
        event: &crate::calendar::NewEvent,
    ) -> Result<crate::calendar::CalendarEvent, SyncError> {
        use crate::calendar::{CalendarEvent, graph_event_patch, parse_event};
        let url = format!(
            "{}/v1.0/me/events/{}",
            self.config.graph,
            message_path_id(id)
        );
        let (status, body) = self.call("PATCH", &url, Some(&graph_event_patch(event)))?;
        match status {
            200 | 201 => {}
            401 | 403 => return Err(calendar_write_denied()),
            404 => {
                return Err(SyncError::Protocol(
                    mail_core::i18n::tr(
                        "这项日程已不在日历中，请刷新后重试",
                        "This event is no longer in the calendar. Refresh and try again",
                    )
                    .into(),
                ));
            }
            _ => {
                let code = body["error"]["code"].as_str().unwrap_or("unknown");
                return Err(SyncError::Protocol(mail_core::t!(
                    "修改日程失败（HTTP {status}：{code}）",
                    "Could not update the event (HTTP {status}: {code})"
                )));
            }
        }
        Ok(parse_event(&body).unwrap_or_else(|| CalendarEvent {
            id: body["id"].as_str().unwrap_or(id).to_owned(),
            subject: event.subject.clone(),
            start: event.start,
            end: event.end,
            all_day: event.all_day,
            location: event.location.clone(),
            organizer: String::new(),
            show_as: String::new(),
            cancelled: false,
            calendar: String::new(),
        }))
    }

    /// 从日历中删除一项日程；已经不在时也算成功。
    pub fn delete_event(&mut self, id: &str) -> Result<(), SyncError> {
        let url = format!(
            "{}/v1.0/me/events/{}",
            self.config.graph,
            message_path_id(id)
        );
        let (status, body) = self.call("DELETE", &url, None)?;
        match status {
            200 | 204 | 404 => Ok(()),
            401 | 403 => Err(calendar_write_denied()),
            _ => {
                let code = body["error"]["code"].as_str().unwrap_or("unknown");
                Err(SyncError::Protocol(mail_core::t!(
                    "删除日程失败（HTTP {status}：{code}）",
                    "Could not delete the event (HTTP {status}: {code})"
                )))
            }
        }
    }

    pub fn mark_read(&mut self, id: &str) -> Result<(), SyncError> {
        self.set_read(id, true).map(|_| ())
    }

    /// 修改一封邮件的已读状态，返回它此刻是否在收件箱中（由修改后的 `parentFolderId` 判断）。
    pub fn set_read(&mut self, id: &str, read: bool) -> Result<bool, SyncError> {
        let url = format!(
            "{}/v1.0/me/messages/{}",
            self.config.graph,
            message_path_id(id)
        );
        let (status, message) = self.call("PATCH", &url, Some(&json!({"isRead": read})))?;
        if !matches!(status, 200 | 204) {
            return Err(SyncError::Protocol(mail_core::t!(
                "更新已读状态失败（HTTP {status}）",
                "Could not update the read state (HTTP {status})"
            )));
        }
        let Some(parent) = message["parentFolderId"].as_str() else {
            return Ok(false);
        };
        Ok(self.folder_id("inbox")?.as_deref() == Some(parent))
    }

    /// 读取 well-known 文件夹（如 `inbox`）的 ID；不存在时为 None。
    fn folder_id(&mut self, folder: &str) -> Result<Option<String>, SyncError> {
        let url = format!(
            "{}/v1.0/me/mailFolders/{folder}?$select=id",
            self.config.graph
        );
        let mut res = self.get(&url)?;
        match res.status().as_u16() {
            200 => {
                let value: Value = res
                    .body_mut()
                    .read_json()
                    .map_err(|e| SyncError::Protocol(e.to_string()))?;
                Ok(value["id"].as_str().map(str::to_owned))
            }
            404 => Ok(None),
            status => Err(SyncError::Protocol(mail_core::t!(
                "读取文件夹 {folder} 失败（HTTP {status}）",
                "Could not read folder {folder} (HTTP {status})"
            ))),
        }
    }

    /// 下载一封邮件的 MIME 原文。
    pub fn download(&mut self, id: &str) -> Result<Vec<u8>, SyncError> {
        self.download_if_present(id)?.ok_or_else(|| {
            SyncError::Protocol(mail_core::t!(
                "邮件 {id} 已删除",
                "Message {id} was deleted"
            ))
        })
    }

    /// 分页列表和下载不是同一次请求，中途移走或删除的邮件可能已不存在。
    pub(crate) fn download_if_present(&mut self, id: &str) -> Result<Option<Vec<u8>>, SyncError> {
        let id = message_path_id(id);
        let url = format!("{}/v1.0/me/messages/{id}/$value", self.config.graph);
        let mut res = self.get(&url)?;
        if res.status().as_u16() == 404 {
            return Ok(None);
        }
        if res.status().as_u16() != 200 {
            return Err(SyncError::Protocol(mail_core::t!(
                "下载邮件 {id} 失败：{}",
                "Could not download message {id}: {}",
                res.status()
            )));
        }
        res.body_mut()
            .read_to_vec()
            .map(Some)
            .map_err(|e| SyncError::Network(e.to_string()))
    }

    /// POST / PATCH 请求（JSON 请求体可选）；返回状态码和 JSON（没有内容时为 Null）。
    /// 返回 401 时刷新令牌并重试一次。
    fn call(
        &mut self,
        method: &str,
        url: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), SyncError> {
        self.conditional_call(method, url, body, None)
    }

    fn conditional_call(
        &mut self,
        method: &str,
        url: &str,
        body: Option<&Value>,
        etag: Option<&str>,
    ) -> Result<(u16, Value), SyncError> {
        if self.tokens.is_expired() {
            self.refresh_tokens()?;
        }
        for attempt in 0..2 {
            let auth = format!("Bearer {}", self.tokens.access_token);
            let result = match method {
                // 草稿按版本删除（If-Match）；日历事件直接删除。
                "DELETE" => {
                    let mut req = self.agent.delete(url).header("Authorization", &auth);
                    if let Some(etag) = etag {
                        req = req.header("If-Match", etag);
                    }
                    req.call()
                }
                "PATCH" => {
                    let mut req = self.agent.patch(url).header("Authorization", &auth);
                    if let Some(etag) = etag {
                        req = req.header("If-Match", etag);
                    }
                    req.send_json(body.ok_or_else(|| {
                        SyncError::Protocol(
                            mail_core::i18n::tr("缺少草稿内容", "The draft content is missing")
                                .into(),
                        )
                    })?)
                }
                _ => {
                    let req = self.agent.post(url).header("Authorization", &auth);
                    match body {
                        Some(value) => req.send_json(value),
                        None => req.send_empty(),
                    }
                }
            };
            let mut res = result.map_err(|e| SyncError::Network(e.to_string()))?;
            let status = res.status().as_u16();
            if status == 401 && attempt == 0 {
                self.refresh_tokens()?;
                continue;
            }
            let text = res.body_mut().read_to_string().unwrap_or_default();
            let value = serde_json::from_str(&text).unwrap_or(Value::Null);
            return Ok((status, value));
        }
        unreachable!()
    }

    fn recipients(list: &[mail_core::Mailbox]) -> Value {
        Value::Array(
            list.iter()
                .map(|m| json!({ "emailAddress": { "name": m.display_name(), "address": m.address } }))
                .collect(),
        )
    }

    /// 草稿的收件人和正文。正文中粘贴的图片（`data:` 地址）换成 `cid:` 引用，图片另行上传为内嵌附件。
    fn draft_fields(draft: &ReplyDraft) -> (Value, Vec<InlineImage>) {
        let (html, images) = mail_core::inline::extract_data_images(&draft.html);
        let mut fields = json!({
            "toRecipients": Self::recipients(&draft.to),
            "ccRecipients": Self::recipients(&draft.cc),
            "body": { "contentType": "HTML", "content": html },
        });
        if let Some(address) = &draft.sender {
            fields["from"] = json!({"emailAddress": {"address": address}});
        }
        (fields, images)
    }

    /// 让草稿的内嵌附件与正文中的图片一致：上传缺少的，删除正文中已不再使用的（只删 parley 上传的图片，
    /// 转发时原信的附件不动）。`prune` 为假且没有图片时不访问服务器。返回附件是否有变化。
    ///
    /// 图片按名称对应：名称由图片内容决定（见 [`InlineImage::file_name`]），重写草稿时不会重复上传。
    fn sync_inline_images(
        &mut self,
        id: &str,
        images: &[InlineImage],
        prune: bool,
    ) -> Result<bool, SyncError> {
        if images.is_empty() && !prune {
            return Ok(false);
        }
        let base = format!(
            "{}/v1.0/me/messages/{}/attachments",
            self.config.graph,
            message_path_id(id)
        );
        let listed = self.get_json(&format!("{base}?$select=id,name,isInline"))?;
        let present: Vec<(String, String)> = listed["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["isInline"].as_bool() == Some(true))
            .filter_map(|a| Some((a["id"].as_str()?.to_owned(), a["name"].as_str()?.to_owned())))
            .collect();
        let wanted: Vec<String> = images.iter().map(InlineImage::file_name).collect();
        let mut changed = false;
        for (attachment, name) in &present {
            if is_pasted_image_name(name) && !wanted.contains(name) {
                let url = format!("{base}/{}", message_path_id(attachment));
                let (status, body) = self.call("DELETE", &url, None)?;
                if !matches!(status, 200 | 204 | 404) {
                    return Err(SyncError::Protocol(mail_core::t!(
                        "无法删除草稿中的图片：{status} {}",
                        "Could not remove an image from the draft: {status} {}",
                        body["error"]["code"]
                    )));
                }
                changed = true;
            }
        }
        for (image, name) in images.iter().zip(&wanted) {
            if present.iter().any(|(_, n)| n == name) {
                continue;
            }
            let attachment = json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": name,
                "contentType": image.content_type,
                "contentBytes": base64::engine::general_purpose::STANDARD.encode(&image.data),
                "isInline": true,
                "contentId": image.content_id,
            });
            let (status, body) = self.call("POST", &base, Some(&attachment))?;
            if status != 201 && status != 200 {
                return Err(SyncError::Protocol(mail_core::t!(
                    "无法上传正文中的图片：{status} {}",
                    "Could not upload an image in the message body: {status} {}",
                    body["error"]["code"]
                )));
            }
            changed = true;
        }
        Ok(changed)
    }

    /// 草稿当前的 ETag（改动附件后版本会变）。
    fn current_etag(&mut self, id: &str) -> Result<Option<String>, SyncError> {
        let url = format!(
            "{}/v1.0/me/messages/{}?$select=id",
            self.config.graph,
            message_path_id(id)
        );
        Ok(self.get_json(&url)?["@odata.etag"]
            .as_str()
            .map(String::from))
    }

    /// 写入草稿后同步内嵌图片；附件有变化时返回新的 ETag，否则沿用写入时的 ETag。
    fn finish_draft(
        &mut self,
        id: Option<&str>,
        etag: Option<String>,
        images: &[InlineImage],
        prune: bool,
    ) -> Result<Option<String>, SyncError> {
        match id {
            Some(id) if !id.is_empty() && self.sync_inline_images(id, images, prune)? => {
                self.current_etag(id)
            }
            _ => Ok(etag),
        }
    }

    /// 创建或按版本更新、删除原信的回复草稿。创建时一次写入正文，避免留下空草稿。
    /// `prune`：服务端草稿可能带有 parley 上传的图片，正文中不再使用的要删掉。
    pub fn write_reply_draft(
        &mut self,
        parent: &str,
        existing: Option<(&str, &str)>,
        draft: Option<&ReplyDraft>,
        prune: bool,
    ) -> Result<Option<String>, SyncError> {
        let base = format!("{}/v1.0/me/messages", self.config.graph);
        let (fields, images) = draft.map(Self::draft_fields).unzip();
        let images = images.unwrap_or_default();
        let (status, body) = match (existing, &fields) {
            (None, Some(fields)) => self.call(
                "POST",
                &format!("{base}/{}/createReplyAll", message_path_id(parent)),
                Some(&json!({"message": fields})),
            )?,
            (Some((id, etag)), fields) => {
                let url = format!("{base}/{}", message_path_id(id));
                self.conditional_call(
                    if fields.is_some() { "PATCH" } else { "DELETE" },
                    &url,
                    fields.as_ref(),
                    Some(etag),
                )?
            }
            (None, None) => return Ok(None),
        };
        match status {
            200 | 201 if fields.is_some() => {
                let id = existing.map(|(id, _)| id).or(body["id"].as_str());
                let etag = body["@odata.etag"].as_str().map(String::from);
                self.finish_draft(id, etag, &images, prune && existing.is_some())
            }
            200 | 201 | 204 => Ok(body["@odata.etag"].as_str().map(String::from)),
            404 | 412 => Err(SyncError::Protocol(
                mail_core::i18n::tr(
                    "邮箱草稿已改变，请重新同步",
                    "The draft changed in the mailbox. Please sync again",
                )
                .into(),
            )),
            _ => Err(SyncError::Protocol(mail_core::t!(
                "保存邮箱草稿失败 {status} {}",
                "Could not save the mailbox draft {status} {}",
                body["error"]["code"]
            ))),
        }
    }

    /// 新邮件或转发草稿：创建（转发用 `createForward` 保留原信附件）、按 ETag 更新或删除。
    /// 返回服务端确认的新 ETag。
    /// `prune` 见 [`Self::write_reply_draft`]。
    pub fn write_new_draft(
        &mut self,
        existing: Option<(&str, &str)>,
        forward_of: Option<&str>,
        subject: &str,
        draft: Option<&ReplyDraft>,
        prune: bool,
    ) -> Result<Option<String>, SyncError> {
        let base = format!("{}/v1.0/me/messages", self.config.graph);
        let (fields, images) = draft
            .map(|d| {
                let (mut fields, images) = Self::draft_fields(d);
                fields["subject"] = json!(subject.trim());
                (fields, images)
            })
            .unzip();
        let images = images.unwrap_or_default();
        let writing = fields.is_some();
        let (status, body) = match (existing, fields) {
            (None, Some(fields)) => match forward_of {
                None => self.call("POST", &base, Some(&fields))?,
                Some(original) => {
                    let (status, created) = self.call(
                        "POST",
                        &format!("{base}/{}/createForward", message_path_id(original)),
                        Some(&json!({})),
                    )?;
                    if status != 201 && status != 200 {
                        return Err(SyncError::Protocol(mail_core::t!(
                            "无法创建转发草稿：{status} {}",
                            "Cannot create the forward draft: {status} {}",
                            created["error"]["code"]
                        )));
                    }
                    let id = created["id"].as_str().unwrap_or_default();
                    self.call(
                        "PATCH",
                        &format!("{base}/{}", message_path_id(id)),
                        Some(&fields),
                    )?
                }
            },
            (Some((id, etag)), fields) => {
                let url = format!("{base}/{}", message_path_id(id));
                self.conditional_call(
                    if fields.is_some() { "PATCH" } else { "DELETE" },
                    &url,
                    fields.as_ref(),
                    Some(etag),
                )?
            }
            (None, None) => return Ok(None),
        };
        match status {
            200 | 201 if writing => {
                let id = existing.map(|(id, _)| id).or(body["id"].as_str());
                let etag = body["@odata.etag"].as_str().map(String::from);
                self.finish_draft(id, etag, &images, prune && existing.is_some())
            }
            200 | 201 | 204 => Ok(body["@odata.etag"].as_str().map(String::from)),
            404 | 412 => Err(SyncError::Protocol(
                mail_core::i18n::tr(
                    "邮箱草稿已改变，请重新同步",
                    "The draft changed in the mailbox. Please sync again",
                )
                .into(),
            )),
            _ => Err(SyncError::Protocol(mail_core::t!(
                "保存邮箱草稿失败 {status} {}",
                "Could not save the mailbox draft {status} {}",
                body["error"]["code"]
            ))),
        }
    }

    /// 回复全部：先用 `createReplyAll` 生成带线程信息的草稿，写入用户确认的收件人和正文，再发送。
    /// `original_id` 是原信的 Graph id。
    pub fn reply_all(
        &mut self,
        original_id: &str,
        draft: &ReplyDraft,
    ) -> Result<SendReport, SyncError> {
        let original_id = message_path_id(original_id);
        let base = format!("{}/v1.0/me/messages", self.config.graph);
        let (status, created) = self.call(
            "POST",
            &format!("{base}/{original_id}/createReplyAll"),
            Some(&json!({})),
        )?;
        if status != 201 && status != 200 {
            return Err(SyncError::Protocol(mail_core::t!(
                "无法生成回复草稿：{status} {}",
                "Cannot create the reply draft: {status} {}",
                created["error"]["code"]
            )));
        }
        let draft_id = created["id"].as_str().unwrap_or_default().to_string();
        let message_id = created["internetMessageId"]
            .as_str()
            .unwrap_or_default()
            .trim_matches(['<', '>'])
            .to_string();
        let (patch, images) = Self::draft_fields(draft);
        let (status, body) = self.call(
            "PATCH",
            &format!("{base}/{}", message_path_id(&draft_id)),
            Some(&patch),
        )?;
        if status != 200 {
            return Err(SyncError::Protocol(mail_core::t!(
                "无法保存回复草稿：{status} {}",
                "Cannot save the reply draft: {status} {}",
                body["error"]["code"]
            )));
        }
        self.sync_inline_images(&draft_id, &images, false)?;
        let status = self.send_draft(&draft_id, &message_id);
        Ok(SendReport {
            message_id,
            draft_id: Some(draft_id),
            status,
        })
    }

    /// 用 Graph 的 `$search` 在整个邮箱中查找，返回最新若干封非草稿邮件的 ID。
    pub fn search(&mut self, query: &str, limit: usize) -> Result<Vec<String>, SyncError> {
        // `$search` 的值本身要放在双引号里；用户输入的引号和反斜杠去掉，按词搜索。
        let cleaned: String = query
            .chars()
            .filter(|c| !matches!(c, '"' | '\\') && !c.is_control())
            .collect();
        let value = format!("\"{}\"", cleaned.trim());
        let encoded: String = form_urlencoded::byte_serialize(value.as_bytes()).collect();
        let url = format!(
            "{}/v1.0/me/messages?$search={encoded}&$top={limit}&$select=id,isDraft",
            self.config.graph
        );
        let body = self.get_json(&url)?;
        Ok(body["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["isDraft"].as_bool() != Some(true))
            .filter_map(|m| m["id"].as_str().map(String::from))
            .collect())
    }

    /// 新邮件：在草稿箱创建一封带主题、收件人和正文的草稿，再发送。
    /// 发送失败时返回的 `draft_id` 可用于 [`Self::send_draft`] 重试，不会留下重复草稿。
    pub fn send_new(&mut self, subject: &str, draft: &ReplyDraft) -> Result<SendReport, SyncError> {
        self.create_and_send(None, subject, draft)
    }

    /// 转发：`createForward` 生成的草稿保留原信的附件和线程信息，再写入收件人、主题和正文后发送。
    pub fn forward(
        &mut self,
        original_id: &str,
        subject: &str,
        draft: &ReplyDraft,
    ) -> Result<SendReport, SyncError> {
        self.create_and_send(Some(original_id), subject, draft)
    }

    fn create_and_send(
        &mut self,
        forward_of: Option<&str>,
        subject: &str,
        draft: &ReplyDraft,
    ) -> Result<SendReport, SyncError> {
        if draft.to.is_empty() && draft.cc.is_empty() {
            return Err(SyncError::Protocol(
                mail_core::i18n::tr("新邮件没有收件人", "The new message has no recipients").into(),
            ));
        }
        let (mut fields, images) = Self::draft_fields(draft);
        fields["subject"] = json!(subject.trim());
        let base = format!("{}/v1.0/me/messages", self.config.graph);
        let (status, created) = match forward_of {
            None => self.call("POST", &base, Some(&fields))?,
            Some(id) => self.call(
                "POST",
                &format!("{base}/{}/createForward", message_path_id(id)),
                Some(&json!({})),
            )?,
        };
        if status != 201 && status != 200 {
            return Err(SyncError::Protocol(mail_core::t!(
                "无法创建新邮件草稿：{status} {}",
                "Cannot create the new message draft: {status} {}",
                created["error"]["code"]
            )));
        }
        if forward_of.is_some() {
            let id = created["id"].as_str().unwrap_or_default();
            let (status, body) = self.call(
                "PATCH",
                &format!("{base}/{}", message_path_id(id)),
                Some(&fields),
            )?;
            if status != 200 {
                return Err(SyncError::Protocol(mail_core::t!(
                    "无法保存转发草稿：{status} {}",
                    "Cannot save the forward draft: {status} {}",
                    body["error"]["code"]
                )));
            }
        }
        let draft_id = created["id"].as_str().unwrap_or_default().to_string();
        let message_id = created["internetMessageId"]
            .as_str()
            .unwrap_or_default()
            .trim_matches(['<', '>'])
            .to_string();
        self.sync_inline_images(&draft_id, &images, false)?;
        let status = self.send_draft(&draft_id, &message_id);
        Ok(SendReport {
            message_id,
            draft_id: Some(draft_id),
            status,
        })
    }

    /// 发送一份草稿；失败或没有确认时到“已发送”核对。也用于“重试”。
    pub fn send_draft(&mut self, draft_id: &str, message_id: &str) -> SendStatus {
        let draft_id = message_path_id(draft_id);
        let url = format!("{}/v1.0/me/messages/{draft_id}/send", self.config.graph);
        let error = match self.call("POST", &url, None) {
            Ok((202, _)) | Ok((200, _)) => return SendStatus::Sent,
            Ok((status, body)) if status < 500 => {
                return SendStatus::NotSent(mail_core::t!(
                    "服务器拒绝发送：{status} {}",
                    "The server refused to send: {status} {}",
                    body["error"]["code"]
                ));
            }
            Ok((status, _)) => mail_core::t!("服务器返回 {status}", "The server returned {status}"),
            Err(e) => e.to_string(),
        };
        match self.find_sent(message_id) {
            Ok(true) => SendStatus::SentConfirmedAfterError,
            Ok(false) => SendStatus::NotSent(error),
            Err(e) => SendStatus::MaybeSent(mail_core::t!(
                "{error}；核对“已发送”也失败：{e}",
                "{error}; checking Sent Items also failed: {e}"
            )),
        }
    }

    /// “已发送”中是否有这封邮件。
    pub fn find_sent(&mut self, message_id: &str) -> Result<bool, SyncError> {
        let filter = format!("internetMessageId eq '<{message_id}>'");
        let encoded: String = form_urlencoded::byte_serialize(filter.as_bytes()).collect();
        let url = format!(
            "{}/v1.0/me/mailFolders/sentitems/messages?$filter={encoded}&$select=id",
            self.config.graph
        );
        let body = self.get_json(&url)?;
        Ok(body["value"].as_array().is_some_and(|v| !v.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_delta_query_is_limited_to_recent_days() {
        let now = time::Date::from_calendar_date(2026, time::Month::December, 1)
            .unwrap()
            .with_hms(9, 30, 0)
            .unwrap()
            .assume_utc();
        let url = delta_start_url("https://graph", "inbox", Some(7), now);
        assert!(
            url.ends_with("&$filter=receivedDateTime%20ge%202026-11-24T00:00:00Z"),
            "{url}"
        );
        let all = delta_start_url("https://graph", "inbox", None, now);
        assert!(!all.contains("$filter"), "{all}");
    }
}
