//! 用 Blitz 把一份 HTML 文档离屏渲染成 PNG。来信和写信框（方案 A）共用。

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use base64::Engine;
use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use std::sync::Arc;

/// 只提供 `data:` 资源的网络层。与应用的 CSP 相同：不加载任何远程资源。
pub struct DataUrlOnly;

impl NetProvider for DataUrlOnly {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.as_str().to_owned();
        let Some(rest) = url.strip_prefix("data:") else {
            handler.error(url, "remote resources are blocked".into());
            return;
        };
        let Some((meta, data)) = rest.split_once(',') else {
            handler.error(url, "bad data url".into());
            return;
        };
        let bytes = if meta.ends_with(";base64") {
            match base64::engine::general_purpose::STANDARD.decode(data) {
                Ok(b) => b,
                Err(e) => return handler.error(url, e.to_string()),
            }
        } else {
            percent_encoding::percent_decode_str(data).collect()
        };
        handler.bytes(url, Bytes::from(bytes));
    }
}

pub struct Rendered {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 按 `width`×`viewport_height` 的视口排版，再按内容高度（不小于视口）整页渲染，与 Chromium 的 fullPage 截图对应。
pub fn render_html(html: &str, width: u32, viewport_height: u32) -> Rendered {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(width, viewport_height, 1.0, ColorScheme::Light)),
        net_provider: Some(Arc::new(DataUrlOnly)),
        base_url: Some("about:blank".into()),
        ..Default::default()
    };
    let mut doc = HtmlDocument::from_html(html, config);
    // 资源（图片）由网络层异步回送，循环处理直到没有新消息。
    for _ in 0..4 {
        doc.handle_messages();
        doc.resolve(0.0);
    }
    let root = doc.root_element();
    let content_h = { let l = root.final_layout(); l.size.height.max(l.scrollable_overflow_rect.bottom()) };
    let height = (content_h.ceil() as u32).max(viewport_height);
    let mut renderer = VelloCpuImageRenderer::new(width, height);
    let mut buf = vec![0u8; (width * height * 4) as usize];
    renderer.render(
        |scene| blitz_paint::paint_scene(scene, &mut doc, 1.0, width, height, 0, 0),
        &mut buf,
    );
    // vello_cpu 输出预乘 alpha；页面背景不透明，这里再垫一层白色保险。
    for px in buf.chunks_exact_mut(4) {
        let a = px[3] as u32;
        for c in &mut px[..3] {
            *c = (*c as u32 + 255 * (255 - a) / 255).min(255) as u8;
        }
        px[3] = 255;
    }
    Rendered { width, height, rgba: buf }
}

pub fn save_png(r: &Rendered, path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::save_buffer(path, &r.rgba, r.width, r.height, image::ColorType::Rgba8).unwrap();
}
