//! 界面语言：英文（默认）或简体中文。
//!
//! 进程内只有一个当前语言，桌面端启动时按设置选定，设置中更改后立即切换。
//! 各个 crate 产生的提示和错误信息都用 [`tr`] 或 [`t!`](crate::t) 按当前语言取文字。

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Lang {
    #[default]
    En,
    Zh,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Zh];

    /// 保存在设置中的标识（BCP 47）。
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh-CN",
        }
    }

    /// 按标识识别语言；`zh`、`zh-CN`、`zh_Hans` 等都算简体中文，其他一律为英文。
    pub fn from_code(code: &str) -> Lang {
        if code.trim().to_ascii_lowercase().starts_with("zh") {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    /// 语言自己的名称，用于语言选择列表。
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Zh => "简体中文",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::Zh,
        _ => Lang::En,
    }
}

pub fn is_zh() -> bool {
    current() == Lang::Zh
}

/// 按当前语言选一段固定文字。
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_zh() { zh } else { en }
}

/// 按当前语言格式化文字，返回 `String`：`t!("已同步 {n} 封", "Synced {n} messages")`。
/// 参数与 `format!` 相同，两种语言都要用到全部参数。
#[macro_export]
macro_rules! t {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_zh() {
            ::std::format!($zh $(, $arg)*)
        } else {
            ::std::format!($en $(, $arg)*)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_default_to_english() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_code(lang.code()), lang);
        }
        assert_eq!(Lang::from_code("zh_Hans"), Lang::Zh);
        assert_eq!(Lang::from_code("fr"), Lang::En);
        assert_eq!(Lang::default(), Lang::En);
    }
}
