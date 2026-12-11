//! 桌面渲染器与窗口事件的适配层。

#[cfg(not(any(feature = "webview", feature = "native")))]
compile_error!("Enable the webview or native feature to build letterdesk-desktop");

#[cfg(all(feature = "native", not(feature = "webview")))]
mod native;
#[cfg(all(feature = "native", not(feature = "webview")))]
mod native_date;
#[cfg(all(feature = "native", not(feature = "webview")))]
pub mod native_editor;
#[cfg(all(feature = "native", not(feature = "webview")))]
mod native_mail;
mod native_select;
#[cfg(feature = "webview")]
mod webview;

#[cfg(all(feature = "native", not(feature = "webview")))]
pub use native::*;
#[cfg(all(feature = "native", not(feature = "webview")))]
pub use native_date::NativeDateTime;
#[cfg(all(feature = "native", not(feature = "webview")))]
pub use native_mail::{MessageBody, native_selftest};
pub use native_select::NativeSelect;
#[cfg(feature = "webview")]
pub use webview::*;

pub const WEBVIEW: bool = cfg!(feature = "webview");

/// 新挂载的单行输入框从 Rust 初始化，编辑期间保留渲染器自己的值和选区。
pub fn initial_field(value: &str) -> Vec<dioxus::prelude::Attribute> {
    let name = if WEBVIEW { "initial_value" } else { "value" };
    vec![dioxus::prelude::Attribute::new(
        name,
        value.to_owned(),
        None,
        false,
    )]
}
