//! 本地设置：保存在系统的配置目录中（可用环境变量 `LETTERDESK_CONFIG_DIR` 覆盖）。
//!
//! 保存“自动分析”的选择（按 AI 连接分别记录，没有记录时为手动分析，在“设置 › AI 设置”中开启）、
//! AI 连接与当前选择（API 密钥不在这里，存入系统凭据管理器），是否显示新邮件通知、是否自动加载外部图片、是否自动更新，
//! 以及邮件信头的 AI 操作（见 [`crate::actions`]）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// 连接标识 → 是否开启自动分析。
    #[serde(default)]
    pub auto_analyze: BTreeMap<String, bool>,
    /// 关闭新邮件的系统通知（默认显示）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mute_notifications: bool,
    /// 保存的 AI 连接。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_connections: Vec<crate::ai_settings::AiConnection>,
    /// 当前使用的 AI 连接标识；为空时使用 Claude Code。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_current: Option<String>,
    /// 关闭自动更新（默认开启，只用于 Windows 安装版）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_auto_update: bool,
    /// 界面语言（`en` 或 `zh-CN`）；没有记录时使用英文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// 不自动加载邮件中的外部图片（默认加载）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub block_remote_images: bool,
    /// 邮件信头的 AI 操作（显示哪些、顺序、名称、自定义操作）；没有记录时使用默认操作。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_actions: Option<Vec<crate::actions::MessageAction>>,
}

/// 是否自动加载邮件中的外部图片；启动时从设置读取，在“设置 › 通用”中更改。
static REMOTE_IMAGES: dioxus::prelude::GlobalSignal<bool> =
    dioxus::prelude::Signal::global(|| !Settings::load().block_remote_images);

/// 当前是否自动加载外部图片（在组件中读取时，更改后会重新渲染）。
pub fn remote_images() -> bool {
    REMOTE_IMAGES()
}

/// 设置中更改：立即生效并保存。
pub fn set_remote_images(on: bool) -> std::io::Result<()> {
    *REMOTE_IMAGES.write() = on;
    let mut settings = Settings::load();
    settings.block_remote_images = !on;
    settings.save()
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("LETTERDESK_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    dirs::config_dir().map(|d| d.join("Letterdesk"))
}

fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.json"))
}

impl Settings {
    /// 保存的界面语言，没有记录时为英文。
    pub fn language(&self) -> crate::lang::Lang {
        self.language
            .as_deref()
            .map(crate::lang::Lang::from_code)
            .unwrap_or_default()
    }

    /// 读取设置；文件不存在或无法解析时返回默认值。
    pub fn load() -> Self {
        settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = settings_path() else {
            return Err(std::io::Error::other(crate::lang::tr(
                "找不到配置目录",
                "Cannot find the settings folder",
            )));
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let mut s = Settings::default();
        s.auto_analyze.insert("claude-code".into(), false);
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        // 旧文件缺字段时用默认值。
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap(),
            Settings::default()
        );
    }
}
