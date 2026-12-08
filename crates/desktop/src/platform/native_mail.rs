//! 每封来信的 HTML 在独立的 Blitz 文档内排版。

use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, Method, NetHandler, NetProvider, Request};
use dioxus::prelude::*;
use dioxus_native::SubDocumentAttr;
use std::sync::Arc;

struct MailResources;

impl NetProvider for MailResources {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = String::from(request.url);
        if let Some(bytes) = inline_resource(&url) {
            handler.bytes(url, bytes);
        } else {
            handler.error(url, "Blocked email resource".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_inline_images_and_fonts_only() {
        assert_eq!(
            inline_resource("data:image/png;base64,aW1hZ2U=").unwrap(),
            Bytes::from_static(b"image")
        );
        assert!(inline_resource("data:font/woff2,embedded").is_some());
        assert!(inline_resource("data:text/css,body{}").is_none());
        assert!(inline_resource("https://example.test/image.png").is_none());
        assert!(inline_resource("file:///example.png").is_none());
    }
}

fn inline_resource(url: &str) -> Option<Bytes> {
    let data = data_url::DataUrl::process(url).ok()?;
    if !matches!(data.mime_type().type_.as_str(), "image" | "font") {
        return None;
    }
    let (bytes, _) = data.decode_to_vec().ok()?;
    Some(bytes.into())
}

struct MailNavigation;

impl NavigationProvider for MailNavigation {
    fn navigate_to(&self, options: NavigationOptions) {
        if options.method == Method::GET {
            crate::links::route(options.url.as_str());
        }
    }
}

#[component]
pub fn MessageBody(srcdoc: String, title: String, #[props(default)] active: bool) -> Element {
    let document = use_memo(use_reactive!(|srcdoc| {
        SubDocumentAttr::new(HtmlDocument::from_html(
            &srcdoc,
            DocumentConfig {
                base_url: Some("about:blank".into()),
                net_provider: Some(Arc::new(MailResources)),
                navigation_provider: Some(Arc::new(MailNavigation)),
                ..Default::default()
            },
        ))
    }));
    rsx! {
        div { class: "frame-wrap",
            web-view {
                id: if active { "ld-email-frame" } else { "" },
                class: "msg-frame",
                title,
                "__webview_document": document(),
            }
        }
    }
}
