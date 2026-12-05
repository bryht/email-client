//! 来信里的链接：点击后交给系统默认浏览器，在新页面中打开，不在应用里跳转。
//!
//! 来信显示在 sandbox iframe 中。Linux（WebKitGTK）和 macOS（WKWebView）把 iframe 里的导航也交给
//! 窗口的导航处理，由 Dioxus 把网页链接交给系统浏览器。Windows 的 WebView2 只把顶层页面的导航交给它，
//! iframe 中的导航走单独的 `FrameNavigationStarting` 事件；不处理的话，链接会直接在 iframe 里打开。
//! [`watch_frames`] 在 Windows 上补上这一步，两处都经 [`route`] 判断。

use crate::newmsg;

/// 判断一次导航是否在 WebView 中继续。网页链接交给系统浏览器，改写过的 `mailto:` 交给写信界面，
/// 这两种都不在 WebView 中继续；其他（如 `about:srcdoc`）照常。
pub fn route(url: &str) -> bool {
    if !newmsg::intercept_navigation(url) {
        return false;
    }
    if is_web_link(url) {
        if let Err(e) = webbrowser::open(url) {
            eprintln!("Could not open the link in the browser: {e}");
        }
        return false;
    }
    true
}

/// 在系统默认浏览器中打开设置里的帮助链接（如 Google Cloud 控制台）。放到后台线程，避免卡住界面。
pub fn open_external(url: &'static str) {
    std::thread::spawn(move || {
        if let Err(e) = webbrowser::open(url) {
            eprintln!("Could not open the link in the browser: {e}");
        }
    });
}

/// 是否为外部网页地址。应用自己的页面在 Windows 上以 `http://dioxus.` 开头，不算外部链接。
fn is_web_link(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    matches!(rest, Some(host) if !host.starts_with("dioxus."))
}

/// Windows：让窗口中所有 iframe 的导航也经过 [`route`]。
#[cfg(windows)]
pub fn watch_frames(webview: &dioxus::desktop::wry::WebView) {
    use dioxus::desktop::wry::WebViewExtWindows;
    use webview2_com::{CoTaskMemPWSTR, NavigationStartingEventHandler};
    use windows_core::PWSTR;

    let handler = NavigationStartingEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut uri = PWSTR::null();
        unsafe { args.Uri(&mut uri)? };
        let uri = CoTaskMemPWSTR::from(uri).to_string();
        if !route(&uri) {
            unsafe { args.SetCancel(true)? };
        }
        Ok(())
    }));
    let mut token = 0i64;
    if let Err(e) = unsafe {
        webview
            .webview()
            .add_FrameNavigationStarting(&handler, &mut token)
    } {
        eprintln!("Could not take over links in messages: {e}");
    }
}

/// 其他平台的 WebView 已把 iframe 导航交给窗口的导航处理，不需要额外处理。
#[cfg(not(windows))]
pub fn watch_frames(_webview: &dioxus::desktop::wry::WebView) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_external_web_links() {
        assert!(is_web_link("https://example.com/landing?x=1"));
        assert!(is_web_link("HTTP://Example.com"));
        assert!(!is_web_link("http://dioxus.index.html/"));
        assert!(!is_web_link("dioxus://index.html/"));
        assert!(!is_web_link("about:srcdoc"));
        assert!(!is_web_link("about:blank"));
        assert!(!is_web_link("letterdesk-mailto:maya@example.com"));
        assert!(!is_web_link("javascript:alert(1)"));
    }

    #[test]
    fn keeps_frame_documents_in_the_webview() {
        assert!(route("about:srcdoc"));
        assert!(route("about:blank"));
    }
}
