//! 桌面渲染器与窗口事件的适配层。

#[cfg(not(any(feature = "webview", feature = "native")))]
compile_error!("Enable the webview or native feature to build letterdesk-desktop");

#[cfg(all(feature = "native", not(feature = "webview")))]
mod native;
#[cfg(feature = "webview")]
mod webview;

#[cfg(all(feature = "native", not(feature = "webview")))]
pub use native::*;
#[cfg(feature = "webview")]
pub use webview::*;

pub const WEBVIEW: bool = cfg!(feature = "webview");
