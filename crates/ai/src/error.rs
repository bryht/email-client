use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("{}", mail_core::t!("找不到命令 `{}`，请确认已安装并在 PATH 中", "Command `{}` not found. Make sure it is installed and on PATH", .0))]
    NotInstalled(String),

    #[error("{}", mail_core::t!("{} 无法满足安全限制，未开放：{}", "{} can't meet the safety restrictions, so it is not enabled: {}", .tool, .reason))]
    Unsafe { tool: String, reason: String },

    #[error("{}", mail_core::t!("{} 运行超过 {:?}，已终止", "{} ran longer than {:?} and was stopped", .tool, .timeout))]
    Timeout { tool: String, timeout: Duration },

    #[error("{}", mail_core::t!("{} 运行失败（退出码 {:?}）：{}", "{} failed (exit code {:?}): {}", .tool, .code, .detail))]
    Failed {
        tool: String,
        code: Option<i32>,
        detail: String,
    },

    #[error("{}", mail_core::t!("{} 请求失败（HTTP {}）：{}", "{} request failed (HTTP {}): {}", .tool, .status, .detail))]
    Http {
        tool: String,
        status: u16,
        detail: String,
    },

    #[error("{}", mail_core::t!("无法连接 {}：{}", "Cannot connect to {}: {}", .tool, .detail))]
    Network { tool: String, detail: String },

    #[error("{}", mail_core::t!("模型输出不符合约定格式，已丢弃：{}", "The model output was not in the expected format and was discarded: {}", .0))]
    InvalidOutput(String),

    #[error("{0}")]
    Config(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
