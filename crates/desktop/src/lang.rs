//! 界面语言（默认英文，可在“设置 › 通用”中改为简体中文）。
//!
//! 文字按 `mail_core::i18n` 的当前语言选取。组件渲染时调用 [`tr`] 或 `t!` 会订阅语言信号，
//! WebView 中的组件在更改语言后立即重新渲染。后台线程只读取当前语言。

use dioxus::prelude::*;
pub use mail_core::i18n::Lang;

static LANG: GlobalSignal<Lang> = Signal::global(mail_core::i18n::current);

/// 在组件渲染（或 effect）中调用时订阅语言信号。
pub fn subscribe() {
    let in_scope = dioxus::core::Runtime::try_current()
        .and_then(|rt| rt.try_current_scope_id())
        .is_some();
    if in_scope {
        let _ = LANG.read();
    }
}

/// 按当前语言选一段固定文字。
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    subscribe();
    mail_core::i18n::tr(zh, en)
}

pub fn current() -> Lang {
    mail_core::i18n::current()
}

/// 启动时按设置选定语言（还没有 Dioxus 运行时）。
pub fn init(lang: Lang) {
    mail_core::i18n::set(lang);
}

/// 保存语言偏好。Blitz alpha 重排整棵界面树时可能访问旧节点，Native 在下次启动时应用。
pub fn change(lang: Lang) -> std::io::Result<()> {
    if crate::platform::WEBVIEW {
        mail_core::i18n::set(lang);
        *LANG.write() = lang;
    }
    let mut settings = crate::settings::Settings::load();
    settings.language = Some(lang.code().to_owned());
    settings.save()
}
