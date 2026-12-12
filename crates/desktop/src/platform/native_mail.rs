//! 每封来信的 HTML 在独立的 Blitz 文档内排版。

use blitz_dom::{
    Attribute, DocGuard, DocGuardMut, Document, DocumentConfig, LocalName, NodeId, QualName, ns,
};
use blitz_html::HtmlDocument;
use blitz_traits::events::{MouseEventButton, UiEvent};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{AbortController, Bytes, Method, NetHandler, NetProvider, Request, Url};
use dioxus::prelude::*;
use dioxus_native::SubDocumentAttr;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::task::Context;
use std::time::Duration;

#[derive(Default)]
struct MailResources {
    /// 标签中直接引用的图片才会获发临时地址。CSS 外链、样式表和字体不能借此联网。
    remote: RwLock<HashMap<String, Url>>,
    /// 下载失败的图片的临时地址：正文随后把其中带说明文字的图片换成文字（见 `MailDocument::poll`）。
    failed: Arc<Mutex<Vec<String>>>,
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
        let failed = self.failed.clone();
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
                _ if aborted() => handler.error(url, "Cancelled email image".into()),
                _ => {
                    failed.lock().unwrap().push(url.clone());
                    handler.error(url, "Could not load email image".into())
                }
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
    fn content_height_adds_the_overflow() {
        // 正文比 body 高时，总高度是 body 的高度加上超出的部分。
        assert_eq!(content_height(440.0, 960.5), 1401);
        assert_eq!(content_height(300.0, 0.0), 300);
        // 很短的正文不低于一行字的高度。
        assert_eq!(content_height(10.0, 0.0), MIN_HEIGHT);
    }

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
        let mut document = Self {
            body: html.query_selector("body").ok().flatten(),
            html,
            resources,
            abort: Some(abort),
            last_height: None,
            pending_remote: allow_remote,
            events,
        };
        if !allow_remote {
            document.show_blocked_image_alts();
        }
        document
    }

    /// 不加载外部图片时，带说明文字（alt）的外部图片换成这段文字，和浏览器显示不出图片时一样，
    /// 正文里的图片按钮、标志等不会变成空白。
    fn show_blocked_image_alts(&mut self) {
        self.show_image_alts(|src| {
            Url::parse(src).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        });
    }

    /// 把 `src` 满足 `matches` 且带说明文字的图片换成说明文字。
    fn show_image_alts(&mut self, matches: impl Fn(&str) -> bool) {
        let (source, alt) = (LocalName::from("src"), LocalName::from("alt"));
        let images = self
            .html
            .query_selector_all("img[src][alt]")
            .unwrap_or_default();
        let blocked = images
            .iter()
            .filter_map(|&node| {
                let element = self.html.get_node(node)?.element_data()?;
                let text = element.attr(alt.clone())?.trim();
                (matches(element.attr(source.clone())?) && !text.is_empty())
                    .then(|| (node, text.to_owned()))
            })
            .collect::<Vec<_>>();
        if blocked.is_empty() {
            return;
        }
        let mut document = self.html.mutate();
        for (node, text) in blocked {
            let class = Attribute {
                name: QualName::new(None, ns!(), LocalName::from("class")),
                value: "parley-image-alt".into(),
            };
            let span = document.create_element(
                QualName::new(None, ns!(html), LocalName::from("span")),
                vec![class],
            );
            let text = document.create_text_node(&text);
            document.append_children(span, &[text]);
            document.replace_node_with(node, &[span]);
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
            let alias = format!("parley-image:{}", uuid::Uuid::new_v4());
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
        // 下载失败的图片和浏览器一样显示说明文字。
        let failed = std::mem::take(&mut *self.resources.failed.lock().unwrap());
        let shown_alts = !failed.is_empty();
        if shown_alts {
            self.show_image_alts(|src| failed.iter().any(|url| url == src));
        }
        let changed = self.html.poll(cx);
        if let Some(body) = self.body.and_then(|id| self.html.get_node(id)) {
            let layout = body.final_layout();
            if layout.size.width > 0.0 {
                let height = content_height(layout.size.height, layout.scroll_height());
                if self.last_height != Some(height) {
                    self.last_height = Some(height);
                    let _ = self.events.unbounded_send(ReaderEvent::Height(height));
                }
            }
        }
        changed || loaded || shown_alts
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

/// 阅读框最矮的高度：一行字的正文加上下边距。
const MIN_HEIGHT: u32 = 48;

/// 正文内容的总高度：`body` 的高度加上超出部分（`scroll_height` 只是超出的那一段，
/// 和网页的 `scrollHeight` 不同）。框在界面上最高为窗口高度的 80%（见 `.frame-wrap`），
/// 更长的正文在框内滚动；这里的上限只防止异常的样式把数值撑得过大。
fn content_height(body_height: f32, overflow: f32) -> u32 {
    ((body_height + overflow).ceil() as u32).clamp(MIN_HEIGHT, 100_000)
}

thread_local! {
    /// 来信正文（按内容区分）上次排版后的高度。
    static HEIGHTS: std::cell::RefCell<std::collections::HashMap<u64, u32>> = Default::default();
}

fn height_key(srcdoc: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    srcdoc.hash(&mut hasher);
    hasher.finish()
}

fn remembered_height(key: &u64) -> Option<u32> {
    HEIGHTS.with(|heights| heights.borrow().get(key).copied())
}

fn remember_height(key: &u64, pixels: u32) {
    HEIGHTS.with(|heights| {
        let mut heights = heights.borrow_mut();
        // 只是排版提示：太多时清空重来，不让它无限增长。
        if heights.len() > 2000 {
            heights.clear();
        }
        heights.insert(*key, pixels);
    });
}

#[component]
pub fn MessageBody(
    srcdoc: String,
    title: String,
    #[props(default)] active: bool,
    #[props(default)] on_activate: Option<EventHandler<()>>,
) -> Element {
    // 时间线重建时（例如点选另一封邮件）先用上次量到的高度排版，恢复的滚动位置才不会被截短。
    let srcdoc_key = height_key(&srcdoc);
    let mut height = use_signal(|| remembered_height(&srcdoc_key).unwrap_or(440));
    let channel = use_coroutine(
        move |mut events: UnboundedReceiver<ReaderEvent>| async move {
            while let Some(event) = events.next().await {
                match event {
                    ReaderEvent::Height(pixels) => {
                        remember_height(&srcdoc_key, pixels);
                        height.set(pixels)
                    }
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
        div { class: "frame-wrap", style: "height:{height}px",
            web-view {
                id: if active { "ld-email-frame" } else { "" },
                class: "msg-frame",
                title,
                "__webview_document": document(),
            }
        }
    }
}
