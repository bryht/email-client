//! 模拟微软身份平台（OAuth 2.0 授权码 + PKCE）与 Microsoft Graph 邮件接口。
//!
//! 路径与真实服务一致，客户端只需把基地址从
//! `https://login.microsoftonline.com` / `https://graph.microsoft.com` 换成本服务的地址：
//!
//! - `GET  /{tenant}/oauth2/v2.0/authorize`：自动同意，302 跳回 `redirect_uri?code=…&state=…`
//! - `POST /{tenant}/oauth2/v2.0/token`：`authorization_code`（校验 PKCE）与 `refresh_token`
//! - `GET  /v1.0/me`
//! - `GET  /v1.0/me/mailFolders/{inbox|sentitems|drafts|archive|junkemail|deleteditems}/messages/delta`：分页
//!   （`Prefer: odata.maxpagesize=N`、`@odata.nextLink`），最后一页给 `@odata.deltaLink`；
//!   带 `$deltatoken` 时只返回变化，删除的邮件以 `@removed` 表示
//! - `GET  /v1.0/me/mailFolders/{folder}`：文件夹是否存在
//! - `GET  /v1.0/me/calendarView?startDateTime=…&endDateTime=…`：日历事件（UTC，分页），
//!   令牌没有 `Calendars.Read` 或 `Calendars.ReadWrite` 时返回 403；刷新令牌时请求未同意的权限返回 `invalid_grant`
//! - `POST /v1.0/me/events`：新建日历事件（时间须为 UTC），令牌没有 `Calendars.ReadWrite` 时返回 403；
//!   同一 `transactionId` 重复提交时返回已建的事件
//! - `PATCH /v1.0/me/events/{id}`：修改主题、时间、地点和正文；`DELETE /v1.0/me/events/{id}`：删除事件。
//!   令牌没有 `Calendars.ReadWrite` 或事件所在日历只读时返回 403，找不到事件时返回 404
//! - `GET /v1.0/me/calendars`：默认日历和其他日历；`GET /v1.0/me/calendars/{id}/calendarView`：
//!   某个日历的事件（`/me/calendarView` 只含默认日历）；`POST /v1.0/me/calendars/{id}/events`：
//!   在某个日历中新建事件，只读日历返回 403
//! - `GET  /v1.0/me/messages/{id}`、`GET /v1.0/me/messages/{id}/$value`（MIME 原文）
//! - `PATCH /v1.0/me/messages/{id}`：`{"isRead": bool}`
//! - `POST /v1.0/me/sendMail`：发信并存入“已发送”
//!
//! - `GET  /v1.0/me/messages?$search="…"&$top=N`：在整个邮箱中按词搜索
//! - `POST /v1.0/me/messages`：新建草稿（主题、收件人、正文）
//! - `POST /v1.0/me/messages/{id}/createForward`：生成引用原信的转发草稿
//! - `POST /v1.0/me/messages/{id}/createReplyAll`：生成带线程信息的回复草稿
//! - `PATCH /v1.0/me/messages/{id}`：草稿可改 `toRecipients`、`ccRecipients`、`subject`、`body`
//! - `GET|POST /v1.0/me/messages/{id}/attachments`、`DELETE …/attachments/{attachmentId}`：
//!   草稿的内嵌图片（`isInline` 的 `fileAttachment`），随正文放进 `multipart/related`
//! - `POST /v1.0/me/messages/{id}/send`：发送草稿（移入“已发送”）
//! - `POST /v1.0/me/messages/{id}/move`：`{"destinationId": "inbox"}`，移动后的邮件使用新 id
//! - `GET  /v1.0/me/mailFolders/{folder}/messages?$filter=internetMessageId eq '<…>'`
//!
//! 测试用的管理接口：`POST /mock/deliver`（请求体为一封 `.eml`，投递到收件箱）、
//! `POST /mock/delete/{id}`、`POST /mock/expire-tokens`（让所有访问令牌失效）、
//! `POST /mock/hide-folder/{name}`（此后该 well-known 文件夹返回 404）、
//! `POST /mock/file/{id}/{archive|junkemail|deleteditems|inbox}`（原地移动，id 不变，模拟 Gmail 的标签）、
//! `POST /mock/drop-next-send`（下一次发送照常发出但返回 503）、
//! `POST /mock/stall-imap`（请求体为毫秒数，此后 IMAP 每次打开文件夹前等这么久，0 恢复）、
//! `POST /mock/stall-delta`（请求体为毫秒数，此后每次返回邮件增量前等这么久，0 恢复；等待期间照常答复其他请求）、
//! `POST /mock/calendar/{writable|readonly}`（请求体为日历名称，新增一个日历，返回其 id）。

use crate::store::{DEFAULT_CALENDAR, Folder, Mailbox, StoredMessage, iso8601};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tiny_http::{Header, Method, Request, Response, Server};

/// 模拟服务接受的应用（客户端）ID。
pub const CLIENT_ID: &str = "00000000-1e77-4de5-8000-000000000001";

const DEFAULT_PAGE_SIZE: usize = 10;

struct CodeGrant {
    redirect_uri: String,
    challenge: String,
    scope: String,
}

#[derive(Default)]
struct AuthState {
    codes: HashMap<String, CodeGrant>,
    /// 访问令牌 → 授予的权限（空格分隔）。
    access: HashMap<String, String>,
    refresh: HashMap<String, String>,
    /// 下一次发送时服务器照常发出，但返回 503（模拟“已发出但客户端没收到确认”）。
    drop_next_send: bool,
    /// 模拟没有这些 well-known 文件夹的邮箱（例如未启用“存档”）。
    hidden_folders: HashSet<String>,
}

/// 运行中的模拟服务。丢弃时停止。
pub struct GraphMock {
    /// 例如 `http://127.0.0.1:8901`，同时作为登录与 Graph 的基地址。
    pub base_url: String,
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for GraphMock {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 在 `addr`（如 `127.0.0.1:0`）上启动模拟服务。
pub fn start(mailbox: Mailbox, addr: &str) -> std::io::Result<GraphMock> {
    let server = Arc::new(Server::http(addr).map_err(std::io::Error::other)?);
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or_default();
    let base_url = format!("http://127.0.0.1:{port}");
    let auth = Arc::new(Mutex::new(AuthState::default()));
    let srv = server.clone();
    let base = base_url.clone();
    let thread = std::thread::spawn(move || {
        while let Ok(request) = srv.recv() {
            // 放慢的邮件增量在另一个线程中等待后再答复，这期间照常答复其他请求（日历、管理接口）。
            let stall = mailbox.delta_stall();
            if !stall.is_zero() && is_delta(&request) {
                let (mailbox, auth, base) = (mailbox.clone(), auth.clone(), base.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(stall);
                    handle(request, &mailbox, &auth, &base);
                });
                continue;
            }
            handle(request, &mailbox, &auth, &base);
        }
    });
    Ok(GraphMock {
        base_url,
        server,
        thread: Some(thread),
    })
}

/// 是否为邮件增量请求（`GET …/mailFolders/{folder}/messages/delta`）。
fn is_delta(request: &Request) -> bool {
    *request.method() == Method::Get && split_url(request.url()).0.ends_with("/messages/delta")
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn json_response(status: u16, body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(body.to_string().into_bytes())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json"))
}

fn graph_error(status: u16, code: &str, message: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(
        status,
        &json!({ "error": { "code": code, "message": message } }),
    )
}

fn oauth_error(error: &str, description: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(
        400,
        &json!({ "error": error, "error_description": description }),
    )
}

fn split_url(url: &str) -> (String, HashMap<String, String>) {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let params = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    (path.to_string(), params)
}

fn read_body(request: &mut Request) -> Vec<u8> {
    let mut body = Vec::new();
    let _ = request.as_reader().read_to_end(&mut body);
    body
}

fn bearer(request: &Request) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer ").map(String::from))
}

fn page_size(request: &Request) -> usize {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Prefer"))
        .and_then(|h| {
            h.value
                .as_str()
                .split(',')
                .find_map(|p| p.trim().strip_prefix("odata.maxpagesize="))
                .and_then(|n| n.trim().parse().ok())
        })
        .filter(|&n: &usize| n > 0)
        .unwrap_or(DEFAULT_PAGE_SIZE)
}

fn token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn recipients(list: &[mail_core::Mailbox]) -> Value {
    Value::Array(list.iter().map(address).collect())
}

fn address(m: &mail_core::Mailbox) -> Value {
    json!({ "emailAddress": { "name": m.display_name(), "address": m.address } })
}

/// 邮件的 Graph JSON 表示（常用字段）。
pub fn message_json(m: &StoredMessage) -> Value {
    let e = &m.email;
    let ts = e.timestamp.unwrap_or(0);
    let preview: String = e.body.chars().take(255).collect();
    json!({
        "@odata.etag": format!("W/\"{}\"",m.version),
        "id": m.graph_id(),
        "internetMessageId": e.message_id.as_ref().map(|id| format!("<{id}>")),
        "conversationId": format!("AAQkAD{:08}", m.n),
        "subject": e.subject,
        "from": address(&e.from),
        "sender": address(&e.from),
        "toRecipients": recipients(&e.to),
        "ccRecipients": recipients(&e.cc),
        "replyTo": recipients(&e.reply_to),
        "receivedDateTime": iso8601(ts),
        "sentDateTime": iso8601(ts),
        "isRead": m.seen,
        "isDraft": m.folder == Folder::Drafts,
        "parentFolderId": m.folder.graph_name(),
        "bodyPreview": preview,
        "hasAttachments": false,
    })
}

fn handle(mut request: Request, mailbox: &Mailbox, auth: &Mutex<AuthState>, base: &str) {
    let (path, params) = split_url(request.url());
    let method = request.method().clone();
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();

    // ---- 登录 ----
    if segments.len() == 4 && segments[1] == "oauth2" && segments[2] == "v2.0" {
        let response = match (method, segments[3]) {
            (Method::Get, "authorize") => authorize(&params, auth),
            (Method::Post, "token") => {
                let body = read_body(&mut request);
                let form: HashMap<String, String> =
                    form_urlencoded::parse(&body).into_owned().collect();
                token_endpoint(&form, auth)
            }
            _ => graph_error(404, "NotFound", "unknown endpoint"),
        };
        let _ = request.respond(response);
        return;
    }

    // ---- 测试管理接口 ----
    if segments.first() == Some(&"mock") {
        let response = match (method, &segments[1..]) {
            (Method::Post, ["deliver"]) => {
                let body = read_body(&mut request);
                match mailbox.deliver(body) {
                    Some(n) => json_response(201, &json!({ "n": n })),
                    None => graph_error(400, "BadRequest", "unparseable message"),
                }
            }
            (Method::Post, ["delete", id]) => match parse_id(id) {
                Some(n) if mailbox.delete(n) => json_response(200, &json!({})),
                _ => graph_error(404, "ErrorItemNotFound", "not found"),
            },
            (Method::Post, ["file", id, folder]) => {
                match (parse_id(id), Folder::from_graph_name(folder)) {
                    (Some(n), Some(f)) if mailbox.relocate(n, f) => json_response(200, &json!({})),
                    _ => graph_error(404, "ErrorItemNotFound", "not found"),
                }
            }
            (Method::Post, ["hide-folder", name]) => {
                auth.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .hidden_folders
                    .insert(name.to_ascii_lowercase());
                json_response(200, &json!({}))
            }
            (Method::Post, ["drop-next-send"]) => {
                auth.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .drop_next_send = true;
                json_response(200, &json!({}))
            }
            (Method::Post, [kind @ ("stall-imap" | "stall-delta")]) => {
                let body = read_body(&mut request);
                match String::from_utf8_lossy(&body).trim().parse() {
                    Ok(ms) => {
                        if *kind == "stall-imap" {
                            mailbox.set_imap_stall(ms);
                        } else {
                            mailbox.set_delta_stall(ms);
                        }
                        json_response(200, &json!({}))
                    }
                    Err(_) => graph_error(400, "BadRequest", "milliseconds required"),
                }
            }
            (Method::Post, ["calendar", access @ ("writable" | "readonly")]) => {
                let body = read_body(&mut request);
                let name = String::from_utf8_lossy(&body).trim().to_owned();
                if name.is_empty() {
                    graph_error(400, "BadRequest", "calendar name required")
                } else {
                    let id = mailbox.add_calendar(&name, *access == "writable");
                    json_response(201, &json!({ "id": id }))
                }
            }
            (Method::Post, ["expire-tokens"]) => {
                auth.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .access
                    .clear();
                json_response(200, &json!({}))
            }
            _ => graph_error(404, "NotFound", "unknown endpoint"),
        };
        let _ = request.respond(response);
        return;
    }

    // ---- Graph：需要有效的访问令牌 ----
    let granted = bearer(&request).and_then(|t| {
        auth.lock()
            .unwrap_or_else(|e| e.into_inner())
            .access
            .get(&t)
            .cloned()
    });
    let Some(granted) = granted else {
        let _ = request.respond(graph_error(
            401,
            "InvalidAuthenticationToken",
            "Access token is empty, invalid or expired.",
        ));
        return;
    };
    let has = |scope: &str| {
        granted
            .split_whitespace()
            .any(|s| s.eq_ignore_ascii_case(scope))
    };
    let denied = || {
        graph_error(
            403,
            "ErrorAccessDenied",
            "Access is denied. Check credentials and try again.",
        )
    };
    let can_read = has("Calendars.Read") || has("Calendars.ReadWrite");
    let calendars = mailbox.calendars();
    let editable = |id: &str| calendars.iter().any(|(c, _)| c.id == id && c.can_edit);
    if segments.as_slice() == ["v1.0", "me", "calendars"] && request.method() == &Method::Get {
        let response = if can_read {
            let items: Vec<Value> = calendars
                .iter()
                .map(|(c, default)| {
                    json!({"id": c.id, "name": c.name, "hexColor": c.color,
                    "canEdit": c.can_edit, "isDefaultCalendar": default})
                })
                .collect();
            json_response(200, &json!({ "value": items }))
        } else {
            denied()
        };
        let _ = request.respond(response);
        return;
    }
    if let ["v1.0", "me", "calendars", calendar, rest] = segments.as_slice() {
        let calendar = (*calendar).to_owned();
        let known = calendars.iter().any(|(c, _)| c.id == calendar);
        let response = match (*rest, request.method()) {
            _ if !known => graph_error(404, "ErrorItemNotFound", "calendar not found"),
            ("calendarView", Method::Get) if can_read => calendar_view(
                mailbox,
                &calendar,
                &params,
                page_size(&request),
                &format!("{base}/v1.0/me/calendars/{calendar}/calendarView"),
            ),
            ("events", Method::Post) if has("Calendars.ReadWrite") && editable(&calendar) => {
                let body: Value =
                    serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
                create_event(mailbox, &calendar, &body)
            }
            ("calendarView" | "events", _) => denied(),
            _ => graph_error(404, "ErrorItemNotFound", "not found"),
        };
        let _ = request.respond(response);
        return;
    }
    if segments.as_slice() == ["v1.0", "me", "events"] && request.method() == &Method::Post {
        let response = if has("Calendars.ReadWrite") {
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            create_event(mailbox, DEFAULT_CALENDAR, &body)
        } else {
            graph_error(
                403,
                "ErrorAccessDenied",
                "Access is denied. Check credentials and try again.",
            )
        };
        let _ = request.respond(response);
        return;
    }
    if let ["v1.0", "me", "events", id] = segments.as_slice()
        && matches!(request.method(), Method::Patch | Method::Delete)
    {
        // 模拟的事件 id 只含字母和数字，不需要解码。
        let id = (*id).to_owned();
        let in_read_only = mailbox
            .events()
            .iter()
            .any(|e| e.id == id && !editable(&e.calendar));
        let response = if !has("Calendars.ReadWrite") || in_read_only {
            graph_error(
                403,
                "ErrorAccessDenied",
                "Access is denied. Check credentials and try again.",
            )
        } else if request.method() == &Method::Delete {
            if mailbox.remove_event(&id) {
                Response::from_data(Vec::new()).with_status_code(204)
            } else {
                graph_error(404, "ErrorItemNotFound", "not found")
            }
        } else {
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            update_event(mailbox, &id, &body)
        };
        let _ = request.respond(response);
        return;
    }
    if segments.as_slice() == ["v1.0", "me", "calendarView"] {
        let response = if can_read {
            calendar_view(
                mailbox,
                DEFAULT_CALENDAR,
                &params,
                page_size(&request),
                &format!("{base}/v1.0/me/calendarView"),
            )
        } else {
            graph_error(
                403,
                "ErrorAccessDenied",
                "Access is denied. Check credentials and try again.",
            )
        };
        let _ = request.respond(response);
        return;
    }

    if let (Some(expected), ["v1.0", "me", "messages", id]) = (
        request.headers().iter().find(|h| h.field.equiv("If-Match")),
        segments.as_slice(),
    ) && !mailbox.snapshot().0.iter().any(|m| {
        !m.deleted
            && m.graph_id() == *id
            && expected.value.as_str() == format!("W/\"{}\"", m.version)
    }) {
        let _ = request.respond(graph_error(
            412,
            "ErrorIrresolvableConflict",
            "draft changed",
        ));
        return;
    }
    let hidden = |folder: &str| {
        auth.lock()
            .unwrap_or_else(|e| e.into_inner())
            .hidden_folders
            .contains(&folder.to_ascii_lowercase())
    };
    if let ["v1.0", "me", "mailFolders", folder, ..] = segments.as_slice()
        && hidden(folder)
    {
        let _ = request.respond(graph_error(404, "ErrorFolderNotFound", "folder not found"));
        return;
    }
    let response = match (method.clone(), segments.as_slice()) {
        (Method::Get, ["v1.0", "me"]) => {
            let (owner, name) = mailbox.owner();
            json_response(
                200,
                &json!({
                    "id": "mock-user-1",
                    "displayName": name,
                    "mail": owner,
                    "userPrincipalName": owner,
                }),
            )
        }
        (Method::Get, ["v1.0", "me", "mailFolders", folder]) => {
            match Folder::from_graph_name(folder) {
                Some(f) => json_response(200, &json!({ "id": f.graph_name() })),
                None => graph_error(404, "ErrorFolderNotFound", "folder not found"),
            }
        }
        (Method::Get, ["v1.0", "me", "mailFolders", folder, "messages", "delta"]) => {
            match Folder::from_graph_name(folder) {
                Some(f) => delta(mailbox, f, folder, &params, page_size(&request), base),
                None => graph_error(404, "ErrorItemNotFound", "folder not found"),
            }
        }
        (Method::Get, ["v1.0", "me", "messages", id]) => {
            with_message(mailbox, id, |m| json_response(200, &message_json(m)))
        }
        (Method::Get, ["v1.0", "me", "messages", id, "$value"]) => with_message(mailbox, id, |m| {
            Response::from_data(m.raw.clone())
                .with_status_code(200)
                .with_header(header("Content-Type", "text/plain"))
        }),
        (Method::Delete, ["v1.0", "me", "messages", id]) => {
            if parse_id(id).is_some_and(|n| mailbox.delete(n)) {
                Response::from_data(Vec::new()).with_status_code(204)
            } else {
                graph_error(404, "ErrorItemNotFound", "not found")
            }
        }
        (Method::Get | Method::Post, ["v1.0", "me", "messages", id, "attachments"]) => {
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            draft_attachments(mailbox, id, &method, None, &body)
        }
        (Method::Delete, ["v1.0", "me", "messages", id, "attachments", attachment]) => {
            draft_attachments(mailbox, id, &method, Some(attachment), &Value::Null)
        }
        (Method::Patch, ["v1.0", "me", "messages", id]) => {
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            patch_message(mailbox, id, &body)
        }
        (Method::Get, ["v1.0", "me", "messages"]) => {
            // `$search="词 词"`：所有词都出现在主题、人名地址或正文中；按时间从新到旧。
            let terms: Vec<String> = params
                .get("$search")
                .map(|q| {
                    q.trim_matches('"')
                        .split_whitespace()
                        .map(str::to_lowercase)
                        .collect()
                })
                .unwrap_or_default();
            let top = params
                .get("$top")
                .and_then(|t| t.parse().ok())
                .unwrap_or(DEFAULT_PAGE_SIZE);
            let (mut messages, _) = mailbox.snapshot();
            messages.retain(|m| !m.deleted && crate::imap::matches_terms(m, &terms));
            messages.sort_by_key(|m| std::cmp::Reverse(m.email.timestamp));
            let items: Vec<Value> = messages.iter().take(top).map(message_json).collect();
            json_response(200, &json!({ "value": items }))
        }
        (Method::Post, ["v1.0", "me", "messages"]) => {
            let fields: Value =
                serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            create_draft(mailbox, &fields)
        }
        (Method::Post, ["v1.0", "me", "messages", id, "move"]) => {
            // 与真实 Graph 相同：移动后的邮件使用新的 id，原 id 在原文件夹的增量同步中报告为删除。
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            let target = body["destinationId"]
                .as_str()
                .and_then(Folder::from_graph_name);
            match (parse_id(id), target) {
                (_, None) => graph_error(400, "ErrorInvalidIdMalformed", "unknown destination"),
                (Some(n), Some(folder)) => match mailbox.move_as_new(n, folder) {
                    Some(moved) => with_message(mailbox, &format!("AAMkAG{moved:08}"), |m| {
                        json_response(201, &message_json(m))
                    }),
                    None => graph_error(404, "ErrorItemNotFound", "not found"),
                },
                (None, _) => graph_error(404, "ErrorItemNotFound", "not found"),
            }
        }
        (Method::Post, ["v1.0", "me", "messages", id, "createForward"]) => {
            create_forward(mailbox, id)
        }
        (Method::Post, ["v1.0", "me", "messages", id, "createReplyAll"]) => {
            let request_body: Value =
                serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            create_reply_all(mailbox, id, &request_body["message"])
        }
        (Method::Post, ["v1.0", "me", "messages", id, "send"]) => {
            let drop = std::mem::take(
                &mut auth
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .drop_next_send,
            );
            let (messages, _) = mailbox.snapshot();
            match parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted)) {
                Some(m) if m.folder == Folder::Drafts => {
                    mailbox.update(m.n, Some(Folder::Sent), None);
                    if drop {
                        graph_error(
                            503,
                            "ServiceUnavailable",
                            "The service is temporarily unavailable.",
                        )
                    } else {
                        Response::from_data(Vec::new()).with_status_code(202)
                    }
                }
                Some(_) => graph_error(400, "ErrorInvalidOperation", "only drafts can be sent"),
                None => graph_error(404, "ErrorItemNotFound", "not found"),
            }
        }
        (Method::Get, ["v1.0", "me", "mailFolders", folder, "messages"]) => {
            match Folder::from_graph_name(folder) {
                Some(f) => {
                    let wanted = params
                        .get("$filter")
                        .and_then(|f| f.strip_prefix("internetMessageId eq '"))
                        .and_then(|f| f.strip_suffix('\''))
                        .map(String::from);
                    let (messages, _) = mailbox.snapshot();
                    let items: Vec<Value> = messages
                        .iter()
                        .filter(|m| m.folder == f && !m.deleted)
                        .map(message_json)
                        .filter(|j| match &wanted {
                            Some(w) => j["internetMessageId"].as_str() == Some(w.as_str()),
                            None => true,
                        })
                        .collect();
                    json_response(200, &json!({ "value": items }))
                }
                None => graph_error(404, "ErrorItemNotFound", "folder not found"),
            }
        }
        (Method::Post, ["v1.0", "me", "sendMail"]) => {
            let body: Value = serde_json::from_slice(&read_body(&mut request)).unwrap_or_default();
            match build_mime(&body["message"], &mailbox.owner(), &Threading::fresh(), &[]) {
                Some(raw) => {
                    if body.get("saveToSentItems").and_then(Value::as_bool) != Some(false) {
                        mailbox.record_sent(raw);
                    }
                    Response::from_data(Vec::new()).with_status_code(202)
                }
                None => graph_error(400, "ErrorInvalidRecipients", "message needs toRecipients"),
            }
        }
        _ => graph_error(404, "NotFound", "unknown endpoint"),
    };
    let _ = request.respond(response);
}

fn parse_id(id: &str) -> Option<u64> {
    id.strip_prefix("AAMkAG").and_then(|n| n.parse().ok())
}

fn with_message(
    mailbox: &Mailbox,
    id: &str,
    f: impl FnOnce(&StoredMessage) -> Response<std::io::Cursor<Vec<u8>>>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (messages, _) = mailbox.snapshot();
    match parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted)) {
        Some(m) => f(m),
        None => graph_error(
            404,
            "ErrorItemNotFound",
            "The specified object was not found in the store.",
        ),
    }
}

fn authorize(
    params: &HashMap<String, String>,
    auth: &Mutex<AuthState>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let get = |k: &str| params.get(k).map(String::as_str).unwrap_or_default();
    let redirect_uri = get("redirect_uri");
    let fail = |msg: &str| {
        Response::from_data(msg.as_bytes().to_vec())
            .with_status_code(400)
            .with_header(header("Content-Type", "text/plain; charset=utf-8"))
    };
    if get("client_id") != CLIENT_ID {
        return fail("AADSTS700016: Application not found (unknown client_id)");
    }
    if get("response_type") != "code" {
        return fail("AADSTS900144: response_type must be code");
    }
    if get("code_challenge").is_empty() || get("code_challenge_method") != "S256" {
        return fail("AADSTS9002325: PKCE with S256 is required for public clients");
    }
    if !(redirect_uri.starts_with("http://localhost")
        || redirect_uri.starts_with("http://127.0.0.1"))
    {
        return fail("AADSTS50011: redirect_uri must be a loopback address");
    }
    let code = token();
    auth.lock().unwrap_or_else(|e| e.into_inner()).codes.insert(
        code.clone(),
        CodeGrant {
            redirect_uri: redirect_uri.to_string(),
            challenge: get("code_challenge").to_string(),
            scope: get("scope").to_string(),
        },
    );
    let mut location = format!("{redirect_uri}?code={code}");
    if !get("state").is_empty() {
        location.push_str("&state=");
        location.extend(form_urlencoded::byte_serialize(get("state").as_bytes()));
    }
    Response::from_data(Vec::new())
        .with_status_code(302)
        .with_header(header("Location", &location))
}

fn token_endpoint(
    form: &HashMap<String, String>,
    auth: &Mutex<AuthState>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let get = |k: &str| form.get(k).map(String::as_str).unwrap_or_default();
    if get("client_id") != CLIENT_ID {
        return oauth_error("invalid_client", "AADSTS700016: unknown client_id");
    }
    let mut state = auth.lock().unwrap_or_else(|e| e.into_inner());
    let scope = match get("grant_type") {
        "authorization_code" => {
            let Some(grant) = state.codes.remove(get("code")) else {
                return oauth_error(
                    "invalid_grant",
                    "AADSTS70008: code is invalid or was already used",
                );
            };
            if grant.redirect_uri != get("redirect_uri") {
                return oauth_error("invalid_grant", "AADSTS50011: redirect_uri mismatch");
            }
            let digest = Sha256::digest(get("code_verifier").as_bytes());
            if URL_SAFE_NO_PAD.encode(digest) != grant.challenge {
                return oauth_error(
                    "invalid_grant",
                    "AADSTS501481: code_verifier does not match code_challenge",
                );
            }
            grant.scope
        }
        "refresh_token" => match state.refresh.remove(get("refresh_token")) {
            // 与微软一致：刷新时不能请求用户没有同意过的权限。
            Some(scope) => {
                let granted: HashSet<String> =
                    scope.split_whitespace().map(str::to_lowercase).collect();
                let missing = get("scope")
                    .split_whitespace()
                    .filter(|s| !matches!(*s, "offline_access" | "openid" | "profile" | "email"))
                    .find(|s| !granted.contains(&s.to_lowercase()));
                if let Some(missing) = missing {
                    let refresh = get("refresh_token").to_owned();
                    state.refresh.insert(refresh, scope);
                    return oauth_error(
                        "invalid_grant",
                        &format!("AADSTS65001: The user has not consented to {missing}"),
                    );
                }
                scope
            }
            None => return oauth_error("invalid_grant", "AADSTS70000: refresh token is invalid"),
        },
        other => {
            return oauth_error(
                "unsupported_grant_type",
                &format!("grant_type {other} is not supported"),
            );
        }
    };
    // 访问令牌只带本次请求的权限；刷新令牌保留用户同意过的全部权限。
    let issued = Some(get("scope"))
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| scope.clone(), str::to_owned);
    let access = token();
    let refresh = token();
    state.access.insert(access.clone(), issued.clone());
    state.refresh.insert(refresh.clone(), scope.clone());
    json_response(
        200,
        &json!({
            "token_type": "Bearer",
            "scope": issued,
            "expires_in": 3600,
            "access_token": access,
            "refresh_token": refresh,
        }),
    )
}

fn delta(
    mailbox: &Mailbox,
    folder: Folder,
    folder_name: &str,
    params: &HashMap<String, String>,
    page: usize,
    base: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (messages, version) = mailbox.snapshot();
    // $skiptoken = "起始版本.偏移.截止版本"；$deltatoken = 上次同步时的版本。
    let (since, offset, upto) = match (params.get("$skiptoken"), params.get("$deltatoken")) {
        (Some(skip), _) => {
            let parts: Vec<u64> = skip.split('.').filter_map(|p| p.parse().ok()).collect();
            match parts.as_slice() {
                [s, o, u] => (*s, *o as usize, *u),
                _ => return graph_error(400, "BadRequest", "invalid $skiptoken"),
            }
        }
        (None, Some(delta)) => match delta.parse() {
            Ok(v) => (v, 0, version),
            Err(_) => return graph_error(400, "BadRequest", "invalid $deltatoken"),
        },
        (None, None) => (0, 0, version),
    };
    let changed: Vec<&StoredMessage> = messages
        .iter()
        .filter(|m| m.folder == folder && m.version > since && m.version <= upto)
        // 首次同步不报告已删除的邮件。
        .filter(|m| since > 0 || !m.deleted)
        .collect();
    let items: Vec<Value> = changed
        .iter()
        .skip(offset)
        .take(page)
        .map(|m| {
            if m.deleted {
                json!({ "id": m.graph_id(), "@removed": { "reason": "deleted" } })
            } else {
                message_json(m)
            }
        })
        .collect();
    let link = format!("{base}/v1.0/me/mailFolders/{folder_name}/messages/delta");
    let mut body = json!({
        "@odata.context": format!("{base}/v1.0/$metadata#Collection(message)"),
        "value": items,
    });
    if offset + page < changed.len() {
        body["@odata.nextLink"] = json!(format!(
            "{link}?$skiptoken={since}.{}.{upto}",
            offset + page
        ));
    } else {
        body["@odata.deltaLink"] = json!(format!("{link}?$deltatoken={upto}"));
    }
    json_response(200, &body)
}

/// Graph 事件的 JSON（时间为 UTC）。
fn event_json(e: &crate::store::MockEvent) -> Value {
    let time = |ts: i64| {
        let iso = iso8601(ts);
        json!({ "dateTime": format!("{}.0000000", iso.trim_end_matches('Z')), "timeZone": "UTC" })
    };
    json!({
        "id": e.id,
        "subject": e.subject,
        "isAllDay": e.all_day,
        "start": time(e.start),
        "end": time(e.end),
        "location": { "displayName": e.location },
        "organizer": { "emailAddress": { "name": e.organizer } },
        "showAs": e.show_as,
        "isCancelled": e.cancelled,
    })
}

/// `POST /me/events`：只接受 UTC 时间；全天事件须从午夜开始。
fn create_event(
    mailbox: &Mailbox,
    calendar: &str,
    body: &Value,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let time = |v: &Value| {
        v["timeZone"]
            .as_str()
            .filter(|z| z.eq_ignore_ascii_case("UTC"))
            .and(v["dateTime"].as_str())
            .and_then(parse_iso)
    };
    let (Some(start), Some(end)) = (time(&body["start"]), time(&body["end"])) else {
        return graph_error(
            400,
            "ErrorInvalidRequest",
            "start and end must be UTC dateTime",
        );
    };
    let all_day = body["isAllDay"].as_bool().unwrap_or(false);
    if end < start || (all_day && (start % 86_400 != 0 || end % 86_400 != 0 || end == start)) {
        return graph_error(400, "ErrorInvalidRequest", "invalid start or end");
    }
    let transaction = body["transactionId"].as_str().unwrap_or_default();
    if !transaction.is_empty()
        && let Some(existing) = mailbox
            .events()
            .into_iter()
            .find(|e| e.transaction == transaction)
    {
        return json_response(201, &event_json(&existing));
    }
    let id = mailbox.add_event_in(
        calendar,
        body["subject"].as_str().unwrap_or_default(),
        start,
        end,
        all_day,
    );
    mailbox.edit_event(&id, |e| {
        e.location = body["location"]["displayName"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        e.body = body["body"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        e.show_as = body["showAs"].as_str().unwrap_or("busy").to_owned();
        e.transaction = transaction.to_owned();
    });
    let created = mailbox
        .events()
        .into_iter()
        .find(|e| e.id == id)
        .expect("just added");
    json_response(201, &event_json(&created))
}

/// `PATCH /me/events/{id}`：只改请求中给出的字段；时间须为 UTC。
fn update_event(mailbox: &Mailbox, id: &str, body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(old) = mailbox.events().into_iter().find(|e| e.id == id) else {
        return graph_error(404, "ErrorItemNotFound", "not found");
    };
    let time = |v: &Value| {
        if v.is_null() {
            return Ok(None);
        }
        v["timeZone"]
            .as_str()
            .filter(|z| z.eq_ignore_ascii_case("UTC"))
            .and(v["dateTime"].as_str())
            .and_then(parse_iso)
            .map(Some)
            .ok_or(())
    };
    let (Ok(start), Ok(end)) = (time(&body["start"]), time(&body["end"])) else {
        return graph_error(
            400,
            "ErrorInvalidRequest",
            "start and end must be UTC dateTime",
        );
    };
    let start = start.unwrap_or(old.start);
    let end = end.unwrap_or(old.end);
    let all_day = body["isAllDay"].as_bool().unwrap_or(old.all_day);
    if end < start || (all_day && (start % 86_400 != 0 || end % 86_400 != 0 || end == start)) {
        return graph_error(400, "ErrorInvalidRequest", "invalid start or end");
    }
    mailbox.edit_event(id, |e| {
        if let Some(subject) = body["subject"].as_str() {
            e.subject = subject.to_owned();
        }
        if let Some(location) = body["location"]["displayName"].as_str() {
            e.location = location.to_owned();
        }
        if let Some(content) = body["body"]["content"].as_str() {
            e.body = content.to_owned();
        }
        (e.start, e.end, e.all_day) = (start, end, all_day);
    });
    let saved = mailbox
        .events()
        .into_iter()
        .find(|e| e.id == id)
        .expect("just edited");
    json_response(200, &event_json(&saved))
}

/// `calendarView`：与 `[startDateTime, endDateTime)` 重叠的事件，时间按 UTC 返回，分页。
/// `$skip` 用于分页（真实服务使用不透明的 `$skiptoken`）。
fn calendar_view(
    mailbox: &Mailbox,
    calendar: &str,
    params: &HashMap<String, String>,
    page: usize,
    link: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let parse = |k: &str| params.get(k).and_then(|v| parse_iso(v));
    let (Some(from), Some(to)) = (parse("startDateTime"), parse("endDateTime")) else {
        return graph_error(
            400,
            "ErrorInvalidParameter",
            "startDateTime and endDateTime are required",
        );
    };
    let skip: usize = params
        .get("$skip")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut events: Vec<_> = mailbox
        .events()
        .into_iter()
        .filter(|e| e.calendar == calendar && e.start < to && e.end.max(e.start + 1) > from)
        .collect();
    events.sort_by_key(|e| (e.start, e.end));
    let items: Vec<Value> = events
        .iter()
        .skip(skip)
        .take(page)
        .map(event_json)
        .collect();
    let mut body = json!({ "value": items });
    if skip + page < events.len() {
        let query: String = form_urlencoded::Serializer::new(String::new())
            .append_pair("startDateTime", &params["startDateTime"])
            .append_pair("endDateTime", &params["endDateTime"])
            .append_pair("$skip", &(skip + page).to_string())
            .finish();
        body["@odata.nextLink"] = json!(format!("{link}?{query}"));
    }
    json_response(200, &body)
}

/// `2026-12-01T00:00:00Z`（秒及以下可省略小数）→ Unix 秒。
fn parse_iso(value: &str) -> Option<i64> {
    let (date, clock) = value.trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').filter_map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()?, d.next()?, d.next()?);
    let mut c = clock
        .split('.')
        .next()?
        .split(':')
        .filter_map(|p| p.parse::<i64>().ok());
    let (h, min, s) = (c.next()?, c.next()?, c.next().unwrap_or(0));
    Some(crate::store::days_to_ts(y, m as u32, day as u32) + h * 3600 + min * 60 + s)
}

/// 生成 MIME 时的线程信息。
struct Threading {
    message_id: String,
    in_reply_to: Option<String>,
    references: Vec<String>,
}

impl Threading {
    fn fresh() -> Self {
        Self {
            message_id: format!("{}@mock.graph", token()),
            in_reply_to: None,
            references: Vec::new(),
        }
    }
}

fn recipients_of(list: &[mail_core::Mailbox]) -> Value {
    Value::Array(
        list.iter()
            .map(|m| json!({ "emailAddress": { "name": m.display_name(), "address": m.address } }))
            .collect(),
    )
}

/// 转发草稿：主题加 `FW: `，正文为原信，引用原信的 Message-ID；收件人待用户填写。
/// 模拟服务不保存附件，真实 Graph 会把原信附件复制到草稿。
fn create_forward(mailbox: &Mailbox, id: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let (messages, _) = mailbox.snapshot();
    let Some(orig) = parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted))
    else {
        return graph_error(404, "ErrorItemNotFound", "not found");
    };
    let owner = mailbox.owner();
    // 模拟服务生成 MIME 需要收件人：先填自己，客户端随后写入真正的收件人。
    let message = json!({
        "subject": format!("FW: {}", orig.email.subject),
        "body": { "contentType": "HTML", "content": orig.email.html },
        "toRecipients": [{ "emailAddress": { "address": owner.0 } }],
    });
    let mut references = orig.email.references.clone();
    references.extend(orig.email.message_id.clone());
    let threading = Threading {
        message_id: format!("{}@mock.graph", token()),
        in_reply_to: orig.email.message_id.clone(),
        references,
    };
    let Some(raw) = build_mime(&message, &owner, &threading, &[]) else {
        return graph_error(500, "ErrorInternalServerError", "could not create draft");
    };
    match mailbox.append(Folder::Drafts, raw) {
        Some(n) => {
            let (messages, _) = mailbox.snapshot();
            let m = messages.iter().find(|m| m.n == n).expect("just added");
            json_response(201, &message_json(m))
        }
        None => graph_error(500, "ErrorInternalServerError", "could not create draft"),
    }
}

/// 新建草稿：使用请求中的主题、收件人和正文，生成新的 Message-ID。
fn create_draft(mailbox: &Mailbox, fields: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut message = json!({
        "subject": "",
        "body": { "contentType": "HTML", "content": "" },
        "toRecipients": [],
        "ccRecipients": [],
    });
    for key in ["from", "subject", "body", "toRecipients", "ccRecipients"] {
        if let Some(value) = fields.get(key) {
            message[key] = value.clone();
        }
    }
    let Some(raw) = build_mime(&message, &mailbox.owner(), &Threading::fresh(), &[]) else {
        return graph_error(400, "ErrorInvalidRecipients", "draft needs toRecipients");
    };
    match mailbox.append(Folder::Drafts, raw) {
        Some(n) => {
            let (messages, _) = mailbox.snapshot();
            let m = messages.iter().find(|m| m.n == n).expect("just added");
            json_response(201, &message_json(m))
        }
        None => graph_error(500, "ErrorInternalServerError", "could not create draft"),
    }
}

/// 生成回复全部的草稿：收件人为原信的 Reply-To（没有时为发件人），抄送为原信其他收件人，去掉自己。
fn create_reply_all(
    mailbox: &Mailbox,
    id: &str,
    fields: &Value,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let (messages, _) = mailbox.snapshot();
    let Some(orig) = parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted))
    else {
        return graph_error(404, "ErrorItemNotFound", "not found");
    };
    let owner = mailbox.owner();
    let reply = orig
        .email
        .reply_all_recipients(std::slice::from_ref(&owner.0));
    let subject = if orig.email.subject.to_lowercase().starts_with("re:") {
        orig.email.subject.clone()
    } else {
        format!("Re: {}", orig.email.subject)
    };
    let mut message = json!({
        "subject": subject,
        "body": { "contentType": "HTML", "content": "" },
        "toRecipients": recipients_of(&reply.to),
        "ccRecipients": recipients_of(&reply.cc),
    });
    for key in ["from", "body", "toRecipients", "ccRecipients"] {
        if let Some(value) = fields.get(key) {
            message[key] = value.clone();
        }
    }
    let mut references = orig.email.references.clone();
    if let Some(mid) = &orig.email.message_id {
        references.push(mid.clone());
    }
    let threading = Threading {
        message_id: format!("{}@mock.graph", token()),
        in_reply_to: orig.email.message_id.clone(),
        references,
    };
    let Some(raw) = build_mime(&message, &owner, &threading, &[]) else {
        return graph_error(
            400,
            "ErrorInvalidRecipients",
            "original message has no recipients to reply to",
        );
    };
    match mailbox.append(Folder::Drafts, raw) {
        Some(n) => {
            let (messages, _) = mailbox.snapshot();
            let m = messages.iter().find(|m| m.n == n).expect("just added");
            json_response(201, &message_json(m))
        }
        None => graph_error(500, "ErrorInternalServerError", "could not create draft"),
    }
}

/// 修改邮件：任何邮件都可改 `isRead`；草稿还可改收件人、主题和正文（保留线程信息与 Message-ID）。
fn patch_message(mailbox: &Mailbox, id: &str, body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let (messages, _) = mailbox.snapshot();
    let Some(m) = parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted))
    else {
        return graph_error(404, "ErrorItemNotFound", "not found");
    };
    let n = m.n;
    if let Some(read) = body.get("isRead").and_then(Value::as_bool) {
        mailbox.set_seen(n, read);
    }
    let edits = ["from", "toRecipients", "ccRecipients", "subject", "body"];
    if edits.iter().any(|k| body.get(*k).is_some()) {
        if m.folder != Folder::Drafts {
            return graph_error(400, "ErrorInvalidOperation", "only drafts can be edited");
        }
        let images = mail_core::inline::inline_images(&m.raw);
        let Some(raw) = rebuild_draft(mailbox, m, body, &images) else {
            return graph_error(400, "ErrorInvalidRecipients", "draft needs toRecipients");
        };
        mailbox.update(n, None, Some(raw));
    } else if body.get("isRead").is_none() {
        return graph_error(400, "BadRequest", "nothing to update");
    }
    with_message(mailbox, id, |m| json_response(200, &message_json(m)))
}

/// 按修改后的字段和内嵌图片重新生成草稿的 MIME，保留线程信息与 Message-ID。
fn rebuild_draft(
    mailbox: &Mailbox,
    m: &StoredMessage,
    body: &Value,
    images: &[mail_core::InlineImage],
) -> Option<Vec<u8>> {
    let edits = ["from", "toRecipients", "ccRecipients", "subject", "body"];
    {
        let e = &m.email;
        let (text_type, text) = if e.html.trim().is_empty() {
            ("Text", e.body.clone())
        } else {
            ("HTML", e.html.clone())
        };
        let mut message = json!({
            "from": {"emailAddress": {"address": e.from.address}},
            "subject": e.subject,
            "body": { "contentType": text_type, "content": text },
            "toRecipients": recipients_of(&e.to),
            "ccRecipients": recipients_of(&e.cc),
        });
        for k in edits {
            if let Some(v) = body.get(k) {
                message[k] = v.clone();
            }
        }
        let threading = Threading {
            message_id: e
                .message_id
                .clone()
                .unwrap_or_else(|| format!("{}@mock.graph", token())),
            in_reply_to: e.in_reply_to.first().cloned(),
            references: e.references.clone(),
        };
        build_mime(&message, &mailbox.owner(), &threading, images)
    }
}

/// 附件的 id：Content-ID 的十六进制。
fn attachment_id(image: &mail_core::InlineImage) -> String {
    image
        .content_id
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 草稿的内嵌图片：列出、添加（`fileAttachment`）和删除。
fn draft_attachments(
    mailbox: &Mailbox,
    id: &str,
    method: &Method,
    attachment: Option<&str>,
    body: &Value,
) -> Response<std::io::Cursor<Vec<u8>>> {
    use base64::Engine;
    let (messages, _) = mailbox.snapshot();
    let Some(m) = parse_id(id).and_then(|n| messages.iter().find(|m| m.n == n && !m.deleted))
    else {
        return graph_error(404, "ErrorItemNotFound", "not found");
    };
    let mut images = mail_core::inline::inline_images(&m.raw);
    match (method, attachment) {
        (Method::Get, None) => {
            let items: Vec<Value> = images
                .iter()
                .map(|i| {
                    json!({
                        "@odata.type": "#microsoft.graph.fileAttachment",
                        "id": attachment_id(i),
                        "name": i.file_name(),
                        "contentType": i.content_type,
                        "size": i.data.len(),
                        "isInline": true,
                    })
                })
                .collect();
            return json_response(200, &json!({ "value": items }));
        }
        _ if m.folder != Folder::Drafts => {
            return graph_error(400, "ErrorInvalidOperation", "only drafts can be edited");
        }
        (Method::Post, None) => {
            let data = body["contentBytes"]
                .as_str()
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok());
            let (Some(data), Some(content_id), Some(content_type), Some(true)) = (
                data,
                body["contentId"].as_str(),
                body["contentType"].as_str(),
                body["isInline"].as_bool(),
            ) else {
                return graph_error(400, "BadRequest", "inline fileAttachment expected");
            };
            if data.len() >= 3 * 1024 * 1024 {
                return graph_error(413, "ErrorAttachmentSizeLimitExceeded", "too large");
            }
            images.push(mail_core::InlineImage {
                content_id: content_id.to_owned(),
                content_type: content_type.to_owned(),
                data,
            });
        }
        (Method::Delete, Some(attachment)) => {
            let before = images.len();
            images.retain(|i| attachment_id(i) != attachment);
            if images.len() == before {
                return graph_error(404, "ErrorItemNotFound", "attachment not found");
            }
        }
        _ => return graph_error(405, "ErrorInvalidRequest", "method not allowed"),
    }
    let Some(raw) = rebuild_draft(mailbox, m, &json!({}), &images) else {
        return graph_error(400, "ErrorInvalidRecipients", "draft needs toRecipients");
    };
    mailbox.update(m.n, None, Some(raw));
    match method {
        Method::Post => json_response(
            201,
            &json!({ "id": attachment_id(images.last().expect("added")) }),
        ),
        _ => Response::from_data(Vec::new()).with_status_code(204),
    }
}

/// 根据 Graph 的 message JSON 生成 MIME 原文（纯文本或 HTML 正文）。
fn build_mime(
    message: &Value,
    owner: &(String, String),
    threading: &Threading,
    images: &[mail_core::InlineImage],
) -> Option<Vec<u8>> {
    let addrs = |key: &str| -> Vec<String> {
        message[key]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|r| r["emailAddress"]["address"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let to = addrs("toRecipients");
    if to.is_empty() {
        return None;
    }
    let cc = addrs("ccRecipients");
    let subject = message["subject"].as_str().unwrap_or_default();
    let content_type = match message["body"]["contentType"].as_str() {
        Some(t) if t.eq_ignore_ascii_case("html") => "text/html",
        _ => "text/plain",
    };
    let content = message["body"]["content"].as_str().unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = crate::store::civil(now);
    let mut raw = format!(
        "From: {} <{}>\r\nTo: {}\r\n",
        owner.1,
        message["from"]["emailAddress"]["address"]
            .as_str()
            .unwrap_or(&owner.0),
        to.join(", ")
    );
    if !cc.is_empty() {
        raw.push_str(&format!("Cc: {}\r\n", cc.join(", ")));
    }
    if let Some(parent) = &threading.in_reply_to {
        raw.push_str(&format!("In-Reply-To: <{parent}>\r\n"));
    }
    if !threading.references.is_empty() {
        let refs: Vec<String> = threading
            .references
            .iter()
            .map(|r| format!("<{r}>"))
            .collect();
        raw.push_str(&format!("References: {}\r\n", refs.join(" ")));
    }
    raw.push_str(&format!(
        "Subject: {subject}\r\nDate: {d:02} {} {y} {h:02}:{mi:02}:{s:02} +0000\r\nMessage-ID: <{}>\r\nMIME-Version: 1.0\r\n",
        crate::store::MONTHS[(mo - 1) as usize],
        threading.message_id
    ));
    if images.is_empty() {
        raw.push_str(&format!(
            "Content-Type: {content_type}; charset=utf-8\r\n\r\n{content}\r\n"
        ));
    } else {
        use base64::Engine;
        let boundary = format!("related-{}", token());
        raw.push_str(&format!(
            "Content-Type: multipart/related; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\nContent-Type: {content_type}; charset=utf-8\r\n\r\n{content}\r\n"
        ));
        for image in images {
            let data = base64::engine::general_purpose::STANDARD.encode(&image.data);
            raw.push_str(&format!(
                "--{boundary}\r\nContent-Type: {}; name=\"{}\"\r\nContent-ID: <{}>\r\nContent-Disposition: inline; filename=\"{}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{data}\r\n",
                image.content_type,
                image.file_name(),
                image.content_id,
                image.file_name(),
            ));
        }
        raw.push_str(&format!("--{boundary}--\r\n"));
    }
    Some(raw.into_bytes())
}
