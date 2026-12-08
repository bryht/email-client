//! 每封来信的 HTML 在独立的 Blitz 文档内排版。

use blitz_dom::{DocGuard, DocGuardMut, Document, DocumentConfig, LocalName, NodeId, QualName, ns};
use blitz_html::HtmlDocument;
use blitz_traits::events::{MouseEventButton, UiEvent};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{AbortController, Bytes, Method, NetHandler, NetProvider, Request, Url};
use dioxus::prelude::*;
use dioxus_native::SubDocumentAttr;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::task::Context;
use std::time::Duration;

#[derive(Default)]
struct MailResources {
    /// 标签中直接引用的图片才会获发临时地址。CSS 外链、样式表和字体不能借此联网。
    remote: RwLock<HashMap<String, Url>>,
}

impl NetProvider for MailResources {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = String::from(request.url);
        if request.method != Method::GET {
            return handler.error(url, "Blocked email resource method".into());
        }
        if let Some(bytes) = inline_resource(&url) {
            return handler.bytes(url, bytes);
        }
        let Some(remote) = self.remote.read().unwrap().get(&url).cloned() else {
            return handler.error(url, "Blocked email resource".into());
        };
        let signal = request.signal;
        tokio::spawn(async move {
            static REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
            let _slot = REQUESTS.acquire().await.expect("image scheduler is open");
            let aborted = || signal.as_ref().is_some_and(|s| s.aborted());
            if aborted() {
                return handler.error(url, "Cancelled email image".into());
            }
            let result = tokio::task::spawn_blocking(move || download_image(&remote)).await;
            match result {
                Ok(Ok(bytes)) if !aborted() => handler.bytes(url, bytes),
                _ => handler.error(url, "Could not load email image".into()),
            }
        });
    }
}

fn download_image(url: &Url) -> Result<Bytes, String> {
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into()
    });
    let mut response = AGENT
        .get(url.as_str())
        .header("Accept", "image/*")
        .call()
        .map_err(|e| e.to_string())?;
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim();
    if !mail_core::inline::is_inline_image_type(content_type) {
        return Err("Unsupported email image type".into());
    }
    response
        .body_mut()
        .with_config()
        .limit(12 * 1024 * 1024)
        .read_to_vec()
        .map(Bytes::from)
        .map_err(|e| e.to_string())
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

pub(super) fn inline_resource(url: &str) -> Option<Bytes> {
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

enum ReaderEvent {
    Height(u32),
    Selected,
}

struct MailDocument {
    html: HtmlDocument,
    resources: Arc<MailResources>,
    abort: Option<AbortController>,
    body: Option<NodeId>,
    last_height: Option<u32>,
    pending_remote: bool,
    events: UnboundedSender<ReaderEvent>,
}

impl MailDocument {
    fn new(srcdoc: &str, allow_remote: bool, events: UnboundedSender<ReaderEvent>) -> Self {
        let resources = Arc::new(MailResources::default());
        let abort = AbortController::default();
        let html = HtmlDocument::from_html(
            srcdoc,
            DocumentConfig {
                base_url: Some("about:blank".into()),
                net_provider: Some(resources.clone()),
                navigation_provider: Some(Arc::new(MailNavigation)),
                abort_signal: Some(abort.signal.clone()),
                ..Default::default()
            },
        );
        Self {
            body: html.query_selector("body").ok().flatten(),
            html,
            resources,
            abort: Some(abort),
            last_height: None,
            pending_remote: allow_remote,
            events,
        }
    }

    fn load_remote_images(&mut self) {
        let source = LocalName::from("src");
        let images = self.html.query_selector_all("img[src]").unwrap_or_default();
        let remotes = images
            .iter()
            .filter_map(|&node| {
                let src = self
                    .html
                    .get_node(node)?
                    .element_data()?
                    .attr(source.clone())?;
                let url = Url::parse(src).ok()?;
                (matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none())
                .then_some((node, url))
            })
            .collect::<Vec<_>>();
        let mut document = self.html.mutate();
        let attr = QualName::new(None, ns!(), source);
        for (node, url) in remotes {
            let alias = format!("letterdesk-image:{}", uuid::Uuid::new_v4());
            self.resources
                .remote
                .write()
                .unwrap()
                .insert(alias.clone(), url);
            document.set_attribute(node, attr.clone(), &alias);
        }
    }
}

impl Drop for MailDocument {
    fn drop(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
}

impl Document for MailDocument {
    fn inner(&self) -> DocGuard<'_> {
        self.html.inner()
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        self.html.inner_mut()
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        let select = matches!(&event, UiEvent::PointerUp(pointer) if pointer.button == MouseEventButton::Main);
        self.html.handle_ui_event(event);
        if select {
            let _ = self.events.unbounded_send(ReaderEvent::Selected);
        }
    }

    fn poll(&mut self, cx: Option<Context<'_>>) -> bool {
        // Dioxus 已把父窗口的 shell provider 交给子文档，此时才发起外部图片加载。
        let loaded = std::mem::take(&mut self.pending_remote);
        if loaded {
            self.load_remote_images();
        }
        let changed = self.html.poll(cx);
        if let Some(body) = self.body.and_then(|id| self.html.get_node(id)) {
            let layout = body.final_layout();
            if layout.size.width > 0.0 {
                let height =
                    (layout.size.height.max(layout.scroll_height()).ceil() as u32).clamp(120, 1200);
                if self.last_height != Some(height) {
                    self.last_height = Some(height);
                    let _ = self.events.unbounded_send(ReaderEvent::Height(height));
                }
            }
        }
        changed || loaded
    }
}

/// 用与实际阅读窗口相同的 Blitz 子文档检查恶意来信。
pub fn native_selftest() -> i32 {
    let email = mail_core::Email::parse(crate::selftest::MALICIOUS_EMAIL.as_bytes())
        .expect("parse the self-test email");
    let source = crate::mail_html::email_srcdoc(&email.html, false, None);
    let (events, _) = futures_channel::mpsc::unbounded();
    let document = MailDocument::new(&source, false, events);
    let mut checks = vec![];
    for selector in [
        "script, iframe, form, input, svg",
        "[onerror], [onload], [onclick], [ontoggle], a[href^='javascript:' i]",
    ] {
        checks.push(serde_json::json!({
            "name": "Disallowed HTML is absent from the message document",
            "ok": matches!(document.html.query_selector(selector), Ok(None)),
            "detail": selector,
        }));
    }
    checks.push(serde_json::json!({
        "name": "The original table cell remains in the message document",
        "ok": matches!(document.html.query_selector("table td"), Ok(Some(_))),
    }));
    let passed = checks.iter().all(|check| check["ok"] == true);
    println!(
        "{}",
        serde_json::json!({ "passed": passed, "checks": checks })
    );
    i32::from(!passed)
}

#[component]
pub fn MessageBody(
    srcdoc: String,
    title: String,
    #[props(default)] active: bool,
    #[props(default)] on_activate: Option<EventHandler<()>>,
) -> Element {
    let mut height = use_signal(|| 440);
    let channel = use_coroutine(
        move |mut events: UnboundedReceiver<ReaderEvent>| async move {
            while let Some(event) = events.next().await {
                match event {
                    ReaderEvent::Height(pixels) => height.set(pixels),
                    ReaderEvent::Selected => {
                        if let Some(activate) = on_activate {
                            activate.call(());
                        }
                    }
                }
            }
        },
    );
    let allow_remote = crate::settings::remote_images();
    let document = use_memo(use_reactive!(|srcdoc, allow_remote| {
        SubDocumentAttr::new(MailDocument::new(&srcdoc, allow_remote, channel.tx()))
    }));
    let height = height();
    rsx! {
        div { class: "frame-wrap", style: "height:{height}px;min-height:120px",
            web-view {
                id: if active { "ld-email-frame" } else { "" },
                class: "msg-frame",
                title,
                "__webview_document": document(),
            }
        }
    }
}
