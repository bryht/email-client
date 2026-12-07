//! Letterdesk 的邮件领域模型。
//!
//! 第一阶段只覆盖 AI 原型需要的部分：解析一封 `.eml`、提取正文、
//! 按“默认回复所有人”的规则确定收件人。

/// 产品名称，界面、窗口标题、通知和 AI 提示中显示。
///
/// 只改显示名称：配置目录、凭据、安装包文件名等标识仍沿用 `Letterdesk`，已安装的版本照常升级、保留账号。
pub const APP_NAME: &str = "Parley";

mod address;
mod body;
pub mod i18n;
pub mod inline;
mod message;

pub use address::Mailbox;
pub use body::{has_quoted, strip_quoted};
pub use inline::InlineImage;
pub use message::{Attachment, Email, ParseError, ReplyRecipients};
