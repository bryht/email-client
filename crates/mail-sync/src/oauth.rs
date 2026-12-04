//! 微软身份平台的 OAuth 2.0 授权码 + PKCE 流程（公共客户端，不需要客户端密钥）。
//!
//! 流程：在本机回环地址上监听一个随机端口 → 用系统浏览器打开授权页 →
//! 用户登录并同意后，浏览器跳回 `http://localhost:端口/` 并带上授权码 →
//! 用授权码和 `code_verifier` 换取访问令牌和刷新令牌。

use crate::SyncError;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// Letterdesk 的公共客户端 ID；使用其他应用注册的发行版可在构建时覆盖。
pub const DEFAULT_OUTLOOK_CLIENT_ID: &str = match option_env!("LETTERDESK_OUTLOOK_CLIENT_ID") {
    Some(id) if !id.is_empty() => id,
    _ => "a0aea515-155b-4205-8918-e6c2ac24301d",
};

/// Outlook 账号的连接配置。
#[derive(Debug, Clone)]
pub struct OutlookConfig {
    /// 登录服务基地址：真实为 `https://login.microsoftonline.com`。
    pub authority: String,
    /// 租户：个人账号和组织账号都允许时用 `common`。
    pub tenant: String,
    /// Graph 基地址：真实为 `https://graph.microsoft.com`。
    pub graph: String,
    /// 在 Azure 门户注册的应用（客户端）ID。
    pub client_id: String,
    pub scopes: Vec<String>,
    /// 首次同步只取最近多少天的邮件；`None` 表示全部。
    pub since_days: Option<u32>,
}

/// Outlook 首次同步默认只取最近几天的邮件。
pub const DEFAULT_OUTLOOK_SYNC_DAYS: u32 = 7;

impl OutlookConfig {
    /// 真实微软服务的配置。
    pub fn microsoft(client_id: &str) -> Self {
        Self::with_base(
            "https://login.microsoftonline.com",
            "https://graph.microsoft.com",
            client_id,
        )
    }

    /// 自定义基地址（例如本地模拟服务，二者可以相同）。
    pub fn with_base(authority: &str, graph: &str, client_id: &str) -> Self {
        Self {
            authority: authority.trim_end_matches('/').to_string(),
            tenant: "common".into(),
            graph: graph.trim_end_matches('/').to_string(),
            client_id: client_id.to_string(),
            scopes: [
                "offline_access",
                "User.Read",
                "Mail.ReadWrite",
                "Mail.Send",
                CALENDAR_WRITE_SCOPE,
            ]
            .map(String::from)
            .to_vec(),
            since_days: Some(DEFAULT_OUTLOOK_SYNC_DAYS),
        }
    }

    fn token_url(&self) -> String {
        format!("{}/{}/oauth2/v2.0/token", self.authority, self.tenant)
    }
}

/// 访问令牌与刷新令牌。刷新令牌需要安全保存（计划存入系统凭据管理器）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    /// 访问令牌过期的 Unix 时间（秒）。
    pub expires_at: u64,
    /// 服务端确认授予的权限（空格分隔）。旧版保存的令牌没有这一项，视为没有日历权限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// 只读日历的权限。较早登录的账号可能只授予了它，或连它也没有；刷新令牌时不能请求未授予的权限，
/// 所以这些账号照常同步邮件，重新连接后才能查看日历或加入日程。
pub const CALENDAR_SCOPE: &str = "Calendars.Read";

/// 读写日历的权限（含读取）。现在登录时申请它，以便从邮件直接加日程。
pub const CALENDAR_WRITE_SCOPE: &str = "Calendars.ReadWrite";

impl Tokens {
    /// 是否已授予某项权限（不区分大小写，兼容 `https://graph.microsoft.com/…` 的完整写法）。
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scope.as_deref().is_some_and(|granted| {
            granted.split_whitespace().any(|s| {
                s.rsplit('/')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case(scope))
            })
        })
    }

    /// 能否读取日历（只读或读写权限都可以）。
    pub fn can_read_calendar(&self) -> bool {
        self.has_scope(CALENDAR_SCOPE) || self.has_scope(CALENDAR_WRITE_SCOPE)
    }

    /// 能否在日历中新建日程。
    pub fn can_write_calendar(&self) -> bool {
        self.has_scope(CALENDAR_WRITE_SCOPE)
    }

    pub fn is_expired(&self) -> bool {
        now_secs() + 60 >= self.expires_at
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// PKCE 的 verifier 与 challenge（S256）。
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        // 两个随机 UUID 拼成 64 个字符的 verifier（RFC 7636 要求 43–128 个字符）。
        let verifier = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

/// 一次进行中的登录：本机回调监听器 + PKCE + state。
pub struct PendingLogin {
    listener: TcpListener,
    pub redirect_uri: String,
    pub authorize_url: String,
    pub(crate) pkce: Pkce,
    state: String,
}

/// 开始登录：在回环地址的随机端口上监听，生成授权页地址。
/// 调用方用系统浏览器打开 `authorize_url`，然后调用 [`PendingLogin::finish`]。
pub fn begin_login(config: &OutlookConfig) -> Result<PendingLogin, SyncError> {
    let endpoint = format!(
        "{}/{}/oauth2/v2.0/authorize",
        config.authority, config.tenant
    );
    pending_login(
        &endpoint,
        "localhost",
        &config.client_id,
        &config.scopes.join(" "),
        &[("response_mode", "query")],
    )
}

pub(crate) fn pending_login(
    endpoint: &str,
    loopback_host: &str,
    client_id: &str,
    scopes: &str,
    extra: &[(&str, &str)],
) -> Result<PendingLogin, SyncError> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://{loopback_host}:{port}/");
    let pkce = Pkce::new();
    let state = uuid::Uuid::new_v4().simple().to_string();
    let mut params = form_urlencoded::Serializer::new(String::new());
    params
        .extend_pairs([
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", &redirect_uri),
            ("scope", scopes),
            ("state", &state),
            ("code_challenge", &pkce.challenge),
            ("code_challenge_method", "S256"),
        ])
        .extend_pairs(extra.iter().copied());
    let authorize_url = format!("{endpoint}?{}", params.finish());
    Ok(PendingLogin {
        listener,
        redirect_uri,
        authorize_url,
        pkce,
        state,
    })
}

fn done_page() -> String {
    let name = mail_core::APP_NAME;
    let text = mail_core::t!(
        "登录完成，可以关闭这个页面，回到 {name}。",
        "Signed in. You can close this page and go back to {name}."
    );
    format!(
        "<!doctype html><meta charset=utf-8><title>{name}</title><p style=\"font-family:sans-serif\">{text}</p>"
    )
}

impl PendingLogin {
    /// 等待浏览器带着授权码跳回（最长 `timeout`），再换取令牌。
    pub fn finish(self, config: &OutlookConfig, timeout: Duration) -> Result<Tokens, SyncError> {
        let code = self.wait_for_code(timeout)?;
        let requested = config.scopes.join(" ");
        let mut tokens = exchange(
            config,
            &[
                ("client_id", config.client_id.as_str()),
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("code_verifier", self.pkce.verifier.as_str()),
                ("scope", requested.as_str()),
            ],
        )?;
        if tokens.scope.is_none() {
            tokens.scope = Some(requested);
        }
        Ok(tokens)
    }

    /// 浏览器常会预先打开不发送请求的空连接，所以所有连接都以非阻塞方式轮询，
    /// 谁先送来完整请求头就处理谁，空连接不会挡住真正的回调。
    pub(crate) fn wait_for_code(&self, timeout: Duration) -> Result<String, SyncError> {
        self.listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        let mut pending: Vec<(TcpStream, Vec<u8>)> = Vec::new();
        loop {
            loop {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true)?;
                        pending.push((stream, Vec::new()));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                }
            }
            let mut i = 0;
            while i < pending.len() {
                match read_request(&mut pending[i]) {
                    Request::Waiting => i += 1,
                    Request::Closed => drop(pending.swap_remove(i)),
                    Request::Target(target) => {
                        let (stream, _) = pending.swap_remove(i);
                        if let Some(result) = self.answer(stream, &target) {
                            return result;
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(SyncError::Auth(
                    mail_core::i18n::tr(
                        "等待浏览器登录超时",
                        "Timed out waiting for the browser sign-in",
                    )
                    .into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 回应一个回调请求；不带授权码的请求（例如 favicon）返回 `None`，继续等待。
    fn answer(&self, mut out: TcpStream, target: &str) -> Option<Result<String, SyncError>> {
        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let params: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let mut respond = |body: &str| {
            let _ = out.set_nonblocking(false);
            let _ = write!(
                out,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        };
        if let Some(error) = params.get("error") {
            respond(&mail_core::t!(
                "登录未完成，请回到 {} 重试。",
                "Sign-in didn't finish. Go back to {} and try again.",
                mail_core::APP_NAME
            ));
            let detail = params.get("error_description").cloned().unwrap_or_default();
            return Some(Err(SyncError::Auth(format!("{error}: {detail}"))));
        }
        let code = params.get("code")?;
        if params.get("state") != Some(&self.state) {
            respond(&mail_core::t!(
                "登录状态不匹配，请回到 {} 重试。",
                "The sign-in state didn't match. Go back to {} and try again.",
                mail_core::APP_NAME
            ));
            return Some(Err(SyncError::Auth(
                mail_core::i18n::tr(
                    "state 不匹配，可能是伪造的回调",
                    "state mismatch; the callback may be forged",
                )
                .into(),
            )));
        }
        respond(&done_page());
        Some(Ok(code.clone()))
    }
}

enum Request {
    /// 请求头还没收完。
    Waiting,
    /// 连接已关闭、出错或请求头过大，丢弃。
    Closed,
    /// 收到完整请求头，附请求行里的目标路径。
    Target(String),
}

/// 读取非阻塞连接上已到达的数据，判断请求头是否完整。
fn read_request((stream, buf): &mut (TcpStream, Vec<u8>)) -> Request {
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Request::Closed,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Request::Closed,
        }
    }
    let text = String::from_utf8_lossy(buf);
    if text.contains("\r\n\r\n") || text.contains("\n\n") {
        let target = text.split_whitespace().nth(1).unwrap_or("/");
        return Request::Target(target.to_owned());
    }
    if buf.len() > 16 * 1024 {
        Request::Closed
    } else {
        Request::Waiting
    }
}

/// 用刷新令牌换取新的令牌（刷新令牌只能用一次，需保存新的）。
/// 日历权限只请求这份令牌已经授予过的那一级（读写、只读或不请求），
/// 以免旧账号因未同意的新权限而无法刷新、连邮件也同步不了。
pub fn refresh(config: &OutlookConfig, tokens: &Tokens) -> Result<Tokens, SyncError> {
    let is_calendar = |s: &str| {
        s.eq_ignore_ascii_case(CALENDAR_SCOPE) || s.eq_ignore_ascii_case(CALENDAR_WRITE_SCOPE)
    };
    let granted_calendar = if tokens.can_write_calendar() {
        Some(CALENDAR_WRITE_SCOPE)
    } else if tokens.has_scope(CALENDAR_SCOPE) {
        Some(CALENDAR_SCOPE)
    } else {
        None
    };
    let mut scopes: Vec<&str> = config
        .scopes
        .iter()
        .map(String::as_str)
        .filter(|s| !is_calendar(s))
        .collect();
    if config.scopes.iter().any(|s| is_calendar(s))
        && let Some(calendar) = granted_calendar
    {
        scopes.push(calendar);
    }
    let requested = scopes.join(" ");
    let mut fresh = exchange(
        config,
        &[
            ("client_id", config.client_id.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", tokens.refresh_token.as_str()),
            ("scope", requested.as_str()),
        ],
    )?;
    if fresh.scope.is_none() {
        fresh.scope = Some(requested);
    }
    Ok(fresh)
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    #[serde(default)]
    scope: Option<String>,
}

fn exchange(config: &OutlookConfig, form: &[(&str, &str)]) -> Result<Tokens, SyncError> {
    exchange_at(&config.token_url(), form, None)
}

pub(crate) fn exchange_at(
    url: &str,
    form: &[(&str, &str)],
    previous_refresh: Option<&str>,
) -> Result<Tokens, SyncError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let mut res = agent
        .post(url)
        .send_form(form.iter().copied())
        .map_err(|e| SyncError::Network(e.to_string()))?;
    let status = res.status().as_u16();
    let body: serde_json::Value = res.body_mut().read_json().map_err(|e| {
        SyncError::Protocol(mail_core::t!(
            "令牌响应无法解析：{e}",
            "Cannot parse the token response: {e}"
        ))
    })?;
    if status != 200 {
        let error = body["error"].as_str().unwrap_or("unknown");
        let detail = body["error_description"].as_str().unwrap_or_default();
        return Err(SyncError::Auth(format!("{error}: {detail}")));
    }
    let t: TokenResponse = serde_json::from_value(body).map_err(|e| {
        SyncError::Protocol(mail_core::t!(
            "令牌响应缺少字段：{e}",
            "The token response is missing a field: {e}"
        ))
    })?;
    Ok(Tokens {
        access_token: t.access_token,
        refresh_token: t
            .refresh_token
            .filter(|s| !s.is_empty())
            .or_else(|| previous_refresh.map(String::from))
            .ok_or_else(|| {
                SyncError::Auth(
                    mail_core::i18n::tr(
                        "请重新连接以获取离线访问权限",
                        "Reconnect to grant offline access",
                    )
                    .into(),
                )
            })?,
        expires_at: now_secs() + t.expires_in,
        scope: t.scope,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_verifier() {
        let p = Pkce::new();
        assert_eq!(p.verifier.len(), 64);
        assert_eq!(
            p.challenge,
            URL_SAFE_NO_PAD.encode(Sha256::digest(p.verifier.as_bytes()))
        );
        assert_ne!(Pkce::new().verifier, p.verifier);
    }

    #[test]
    fn authorize_url_has_required_parameters() {
        let config = OutlookConfig::microsoft("my-client");
        let login = begin_login(&config).unwrap();
        let url = &login.authorize_url;
        assert!(url.starts_with("https://login.microsoftonline.com/common/oauth2/v2.0/authorize?"));
        for part in [
            "client_id=my-client",
            "response_type=code",
            "code_challenge_method=S256",
            "offline_access",
            "Mail.ReadWrite",
        ] {
            assert!(url.contains(part), "{part} missing in {url}");
        }
        assert!(login.redirect_uri.starts_with("http://localhost:"));
    }

    #[test]
    fn idle_preconnect_does_not_block_the_callback() {
        let login = begin_login(&OutlookConfig::microsoft("my-client")).unwrap();
        let port = login.listener.local_addr().unwrap().port();
        // 浏览器预连接：打开后一直不发送任何内容。
        let _idle = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let state = login.state.clone();
        let browser = std::thread::spawn(move || {
            let mut real = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                real,
                "GET /?code=abc&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .unwrap();
            let mut page = String::new();
            real.read_to_string(&mut page).unwrap();
            page
        });
        let code = login.wait_for_code(Duration::from_secs(5)).unwrap();
        assert_eq!(code, "abc");
        assert!(browser.join().unwrap().contains("Signed in"));
    }
}
