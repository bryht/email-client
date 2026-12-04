//! Letterdesk 收信同步。
//!
//! - [`oauth`]：微软登录（授权码 + PKCE，本机回调）；
//! - [`outlook`]：Microsoft Graph 按文件夹增量同步、下载原文；
//! - [`credentials`]：令牌与应用专用密码存入系统凭据管理器；
//! - [`gmail`]：Gmail 的 IMAP 增量同步（按 X-GM-MSGID 去重）与 SMTP 发信；
//! - [`maildir`]：把邮件和同步状态写入本地 SQLite 邮箱；
//! - [`calendar`]：Outlook 日历（读取、从邮件加日程）、本地缓存与 `.ics` 文件。
//!
//! 可以对着 `mock-servers` 的模拟服务开发与测试，换成真实地址即可连接真实账号。

pub mod account;
pub mod calendar;
pub mod compose;
pub mod credentials;
pub mod gmail;
mod google;
pub mod maildir;
pub mod oauth;
pub mod outlook;
pub mod send;

/// 在服务器上搜索的结果：`found` 封符合条件（最多取前若干封），其中 `downloaded` 封此前不在本地。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerSearch {
    pub found: usize,
    pub downloaded: usize,
}

/// 每次在服务器上搜索最多取回的邮件数（从新到旧）。
pub const SERVER_SEARCH_LIMIT: usize = 50;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Store(#[from] mail_store::Error),
    #[error("{}", mail_core::t!("登录失败：{}", "Sign-in failed: {}", .0))]
    Auth(String),
    #[error("{}", mail_core::t!("网络错误：{}", "Network error: {}", .0))]
    Network(String),
    #[error("{}", mail_core::t!("系统凭据管理器不可用：{}", "The system credential store is unavailable: {}", .0))]
    Credential(String),
    #[error("{}", mail_core::t!("服务返回了意外的内容：{}", "The service returned something unexpected: {}", .0))]
    Protocol(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
