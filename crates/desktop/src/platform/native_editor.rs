//! Blitz 子文档内的原生写信框。Rust 的编辑器模型保有文字、格式、光标与选区。
use crate::composer::{ComposerProps, EDITOR_ID, MAX_PASTED_IMAGE};
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use blitz_dom::{BoundingRect, DocGuard, DocGuardMut, Document, DocumentConfig, LocalName, NodeId};
use blitz_html::HtmlDocument;
use blitz_traits::events::{BlitzImeEvent, BlitzKeyEvent, MouseEventButton, UiEvent};
use blitz_traits::net::{Method, NetHandler, NetProvider, Request};
use dioxus::prelude::Modifiers as DomModifiers;
use dioxus::prelude::*;
use dioxus_native::winit::data_transfer::{DataTransferId, DataTransferSendBuilder, TypeHint};
use dioxus_native::winit::event::{ElementState, WindowEvent};
use dioxus_native::winit::event_loop::{ActiveEventLoop, AsyncRequestSerial};
use dioxus_native::winit::keyboard::{Key as WinitKey, ModifiersState};
use dioxus_native::{NodeHandle, SubDocumentAttr};
use editor_model::{
    Block, BlockKind, Doc, Editor, ImageFormat, InlineImage, ListKind, Mark, Pos, view_to_html,
};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use keyboard_types::{Key as NativeKey, Modifiers, NamedKey as NativeNamedKey};
use std::io::Cursor;
use std::sync::Arc;
use std::task::{Context, Poll};

const PAGE: &str = "<!doctype html><meta charset='utf-8'><style>
:root { color-scheme:light dark; font:14.5px/1.6 system-ui, 'Segoe UI', sans-serif }
body { margin:0; color:#1d2125; background:#fff; cursor:text }
@media (prefers-color-scheme:dark) { body { color:#e5e8e6; background:#1c201f } }
main { padding:14px 16px; white-space:pre-wrap; overflow-wrap:anywhere; min-height:180px }
p, ul, ol, blockquote { margin-top:0; margin-bottom:10px }
img { max-width:100%; height:auto; vertical-align:bottom }
.ld-sel { background:#80bd9d; color:#17251c }
.ld-preedit { text-decoration:underline }
.ld-caret { display:inline-block; width:0; height:1.1em; border-left:1px solid currentColor;
  vertical-align:-.15em; pointer-events:none; animation:caret-blink 1s step-end infinite }
main:has(.ld-sel) .ld-caret { visibility:hidden }
@keyframes caret-blink { 50% { opacity:0 } }
</style><main></main>";

#[derive(Clone, Copy)]
enum Format {
    Mark(Mark),
    List(ListKind),
    Clear,
}

enum Command {
    Format(Format),
    Link(String),
    PasteText(String),
    PasteHtml(String),
    PasteImage(InlineImage),
    Replace(String),
    Focus(bool),
    Disabled(bool),
}

struct EditorResources;

impl NetProvider for EditorResources {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = String::from(request.url);
        if request.method == Method::GET
            && let Some(bytes) = super::native_mail::inline_resource(&url)
        {
            handler.bytes(url, bytes);
        } else {
            handler.error(url, "Blocked editor resource".into());
        }
    }
}

struct EditorDocument {
    html: HtmlDocument,
    root: NodeId,
    editor: Editor,
    drag: bool,
    focused: bool,
    disabled: bool,
    follow_caret: bool,
    ime_area: Option<[f32; 4]>,
    preferred_x: Option<f32>,
    input: UnboundedReceiver<Command>,
    snapshots: UnboundedSender<String>,
    /// 最新的正文 HTML，尚未写回 `content` 时为 `Some`。见 [`flush`]。
    latest: Latest,
}

impl EditorDocument {
    fn new(
        html: &str,
        input: UnboundedReceiver<Command>,
        snapshots: UnboundedSender<String>,
        latest: Latest,
    ) -> Self {
        let document = HtmlDocument::from_html(
            PAGE,
            DocumentConfig {
                base_url: Some("about:blank".into()),
                html_parser_provider: Some(Arc::new(blitz_html::HtmlProvider)),
                net_provider: Some(Arc::new(EditorResources)),
                ..Default::default()
            },
        );
        let root = document
            .query_selector("main")
            .ok()
            .flatten()
            .expect("editor root");
        let mut this = Self {
            html: document,
            root,
            editor: Editor::new(Doc::parse_html(html)),
            drag: false,
            focused: false,
            disabled: false,
            follow_caret: false,
            ime_area: None,
            preferred_x: None,
            input,
            snapshots,
            latest,
        };
        this.render();
        this
    }

    fn render(&mut self) {
        let mut view = self.editor.view();
        if !self.focused {
            view.caret = None;
        } else if view.caret.is_none() {
            view.caret = Some(self.editor.caret());
        }
        self.html
            .mutate()
            .set_inner_html(self.root, &view_to_html(&view));
        self.follow_caret = view.caret.is_some();
        self.html.shell_provider.request_redraw();
    }

    fn scroll_by(&mut self, delta: f64, height: f64) -> f64 {
        let Some(body) = self.html.get_client_bounding_rect(self.root) else {
            return 0.0;
        };
        let mut scroll = self.html.viewport_scroll();
        let max = (body.y + scroll.y + body.height - height).max(0.0);
        let next = (scroll.y + delta).clamp(0.0, max);
        let applied = next - scroll.y;
        if applied.abs() > 0.5 {
            scroll.y = next;
            self.html.set_viewport_scroll(scroll);
            self.html.shell_provider.request_redraw();
        }
        applied
    }

    fn caret_rect(&self) -> Option<BoundingRect> {
        let caret = self.html.query_selector(".ld-caret").ok().flatten()?;
        self.html.get_client_bounding_rect(caret)
    }

    fn after_layout(&mut self, editor: BoundingRect) {
        let Some(mut caret) = self.caret_rect() else {
            return;
        };
        if caret.height <= 0.0 {
            // DOM 变更后，用下一帧计算出的行框定位。
            self.html.shell_provider.request_redraw();
            return;
        }
        if std::mem::take(&mut self.follow_caret) {
            let delta = if caret.y < 8.0 {
                caret.y - 8.0
            } else {
                (caret.y + caret.height + 8.0 - editor.height).max(0.0)
            };
            if delta != 0.0 {
                caret.y -= self.scroll_by(delta, editor.height);
            }
        }
        let area = [
            (editor.x + caret.x) as f32,
            (editor.y + caret.y.clamp(0.0, editor.height)) as f32,
            caret.width.max(1.0) as f32,
            caret.height as f32,
        ];
        if self.ime_area != Some(area) {
            self.ime_area = Some(area);
            self.html
                .shell_provider
                .set_ime_cursor_area(area[0], area[1], area[2], area[3]);
        }
    }

    fn change(&mut self, apply: impl FnOnce(&mut Editor)) {
        let old = self.editor.doc.clone();
        apply(&mut self.editor);
        if self.editor.doc != old {
            let html = crate::mail_html::clean_composer_html(&self.editor.doc.to_html());
            *self.latest.lock().unwrap() = Some(html.clone());
            let _ = self.snapshots.unbounded_send(html);
        }
        self.render();
    }

    fn focus(&mut self, focused: bool) {
        self.focused = focused;
        self.html
            .shell_provider
            .set_ime_enabled(focused && !self.disabled);
        if !focused {
            self.editor.set_preedit("", None);
            self.ime_area = None;
        }
        self.render();
    }

    fn position(&self, x: f32, y: f32) -> Option<Pos> {
        let view = self.editor.view();
        let make_pos = |block: usize, offset: usize| {
            let caret = view.caret.unwrap_or_else(|| self.editor.caret());
            let offset = if self.focused && caret.block == block && offset > caret.offset {
                offset
                    .saturating_sub('\u{fffc}'.len_utf8())
                    .max(caret.offset)
            } else {
                offset
            };
            let end = view.doc.blocks.get(block).map_or(0, |b| b.text().len());
            Pos {
                block,
                offset: self.editor.view_offset_to_model(block, offset.min(end)),
            }
        };
        let attr = LocalName::from("data-b");
        let block_at = |mut id| -> Option<usize> {
            loop {
                let node = self.html.get_node(id)?;
                if let Some(text) = node.attr(attr.clone()) {
                    return text.parse().ok();
                }
                id = node.parent?;
            }
        };
        if let Some((id, offset)) = self.html.find_text_position(x, y)
            && let Some(block) = block_at(id)
        {
            return Some(make_pos(block, offset));
        }
        // 宽窗留白和空段落也能落下光标。按最近的行框夹紧坐标。
        let nearest = self
            .html
            .query_selector_all("[data-b]")
            .ok()?
            .into_iter()
            .filter_map(|id| {
                let block = block_at(id)?;
                let rect = self.html.get_client_bounding_rect(id)?;
                let distance = (rect.y as f32 - y)
                    .max(y - (rect.y + rect.height) as f32)
                    .max(0.0);
                Some((distance, id, rect, block))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let (_, id, rect, block) = nearest;
        let node = self.html.get_node(id)?;
        let x = (x - rect.x as f32).clamp(0.0, rect.width as f32);
        let y = (y - rect.y as f32).clamp(0.0, (rect.height as f32 - 1.0).max(0.0));
        Some(make_pos(
            block,
            node.text_offset_at_point(x, y).unwrap_or_default(),
        ))
    }

    fn document_edge(&mut self, down: bool, extend: bool) {
        let block = if down {
            self.editor.doc.blocks.len() - 1
        } else {
            0
        };
        let offset = if down {
            self.editor.doc.blocks[block].text().len()
        } else {
            0
        };
        self.change(|edit| edit.set_caret(Pos { block, offset }, extend));
    }

    fn move_vertically(&mut self, down: bool, extend: bool) {
        let Some(rect) = self.caret_rect() else {
            return;
        };
        let x = *self.preferred_x.get_or_insert(rect.x as f32);
        let row_height = rect.height / 1.1 * 1.6;
        let y = rect.y + rect.height / 2.0 + if down { row_height } else { -row_height };
        let current = self.editor.caret();
        if let Some(target) = self.position(x, y as f32)
            && if down {
                (target.block, target.offset) > (current.block, current.offset)
            } else {
                (target.block, target.offset) < (current.block, current.offset)
            }
        {
            self.change(|edit| edit.set_caret(target, extend));
        } else {
            self.document_edge(down, extend);
        }
    }

    fn key(&mut self, event: BlitzKeyEvent) {
        if event.is_composing {
            return;
        }
        let shift = event.modifiers.contains(Modifiers::SHIFT);
        let command = event
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META);
        let word = event.modifiers.contains(Modifiers::CONTROL);
        if !matches!(
            event.key,
            NativeKey::Named(NativeNamedKey::ArrowUp | NativeNamedKey::ArrowDown)
        ) {
            self.preferred_x = None;
        }
        if command && let NativeKey::Character(key) = &event.key {
            match key.to_ascii_lowercase().as_str() {
                "a" => self.change(Editor::select_all),
                "b" => self.change(|edit| edit.toggle_mark(Mark::Bold)),
                "i" => self.change(|edit| edit.toggle_mark(Mark::Italic)),
                "u" => self.change(|edit| edit.toggle_mark(Mark::Underline)),
                "z" if shift => self.change(Editor::redo),
                "z" => self.change(Editor::undo),
                "y" => self.change(Editor::redo),
                _ => {}
            }
            return;
        }
        match event.key {
            NativeKey::Named(NativeNamedKey::ArrowLeft) => {
                self.change(|edit| edit.move_left(shift, word))
            }
            NativeKey::Named(NativeNamedKey::ArrowRight) => {
                self.change(|edit| edit.move_right(shift, word))
            }
            NativeKey::Named(NativeNamedKey::ArrowUp) => self.move_vertically(false, shift),
            NativeKey::Named(NativeNamedKey::ArrowDown) => self.move_vertically(true, shift),
            NativeKey::Named(NativeNamedKey::Home) if command => self.document_edge(false, shift),
            NativeKey::Named(NativeNamedKey::End) if command => self.document_edge(true, shift),
            NativeKey::Named(NativeNamedKey::Home) => {
                self.change(|edit| edit.move_block_edge(false, shift))
            }
            NativeKey::Named(NativeNamedKey::End) => {
                self.change(|edit| edit.move_block_edge(true, shift))
            }
            NativeKey::Named(NativeNamedKey::Backspace) => self.change(|edit| edit.backspace(word)),
            NativeKey::Named(NativeNamedKey::Delete) => {
                self.change(|edit| edit.delete_forward(word))
            }
            NativeKey::Named(NativeNamedKey::Enter) if !command => self.change(Editor::enter),
            NativeKey::Character(text) if !command => self.change(|edit| edit.insert_text(&text)),
            _ => {}
        }
    }
}

impl Document for EditorDocument {
    fn inner(&self) -> DocGuard<'_> {
        self.html.inner()
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        self.html.inner_mut()
    }

    fn poll(&mut self, mut cx: Option<Context<'_>>) -> bool {
        let mut changed = self
            .html
            .poll(cx.as_ref().map(|cx| Context::from_waker(cx.waker())));
        while let Some(context) = cx.as_mut() {
            let Poll::Ready(Some(command)) = self.input.poll_next_unpin(context) else {
                break;
            };
            match command {
                Command::Focus(focused) => self.focus(focused),
                Command::Disabled(disabled) => {
                    self.disabled = disabled;
                    if disabled {
                        self.focus(false);
                    }
                }
                Command::Replace(html) => {
                    self.editor = Editor::new(Doc::parse_html(&html));
                    self.render();
                }
                Command::Format(format) if !self.disabled => match format {
                    Format::Mark(mark) => self.change(|edit| edit.toggle_mark(mark)),
                    Format::List(list) => self.change(|edit| edit.toggle_block(list)),
                    Format::Clear => self.change(Editor::clear_formatting),
                },
                Command::Link(url) if !self.disabled => {
                    self.change(|edit| edit.set_link(Some(&url)))
                }
                Command::PasteText(text) if self.focused && !self.disabled => {
                    self.change(|edit| edit.commit(&text));
                }
                Command::PasteHtml(html) if self.focused && !self.disabled => {
                    let fragment = html
                        .split_once("<!--StartFragment-->")
                        .and_then(|(_, tail)| tail.split_once("<!--EndFragment-->"))
                        .map_or(html.as_str(), |(inside, _)| inside);
                    let doc = Doc::parse_html(&crate::mail_html::clean_composer_html(fragment));
                    self.change(|edit| edit.insert_fragment(doc));
                }
                Command::PasteImage(image) if self.focused && !self.disabled => {
                    self.change(|edit| {
                        edit.insert_fragment(Doc {
                            blocks: vec![Block {
                                kind: BlockKind::Image { image },
                                runs: Vec::new(),
                            }],
                        })
                    });
                }
                Command::Format(_)
                | Command::Link(_)
                | Command::PasteText(_)
                | Command::PasteHtml(_)
                | Command::PasteImage(_) => {}
            }
            changed = true;
        }
        changed
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        if self.disabled {
            return;
        }
        match event {
            UiEvent::PointerDown(pointer) if pointer.button == MouseEventButton::Main => {
                let x = pointer.coords.client_x;
                let y = pointer.coords.client_y;
                if let Some(pos) = self.position(x, y) {
                    self.preferred_x = None;
                    self.editor
                        .set_caret(pos, pointer.mods.contains(Modifiers::SHIFT));
                    self.drag = true;
                    self.focus(true);
                }
            }
            UiEvent::PointerMove(pointer) if self.drag => {
                if let Some(pos) = self.position(pointer.coords.client_x, pointer.coords.client_y) {
                    self.editor.set_caret(pos, true);
                    self.render();
                }
            }
            UiEvent::PointerUp(_) | UiEvent::PointerCancel(_) => self.drag = false,
            UiEvent::Wheel(wheel) => {
                let (_, height) = self.html.viewport().logical_size();
                let (_, delta) = wheel.delta.to_pixels(blitz_dom::wheel_notch_px());
                self.follow_caret = false;
                self.scroll_by(-delta, f64::from(height));
            }
            UiEvent::KeyDown(event) => self.key(event),
            UiEvent::Ime(BlitzImeEvent::Preedit(text, cursor)) => {
                self.editor.set_preedit(&text, cursor.map(|(_, end)| end));
                self.render();
            }
            UiEvent::Ime(BlitzImeEvent::Commit(text)) | UiEvent::Paste(text) => {
                self.change(|edit| edit.commit(&text))
            }
            _ => self.html.handle_ui_event(event),
        }
    }
}

fn request_paste(
    event_loop: &dyn ActiveEventLoop,
    id: DataTransferId,
    plain_only: bool,
    start: usize,
) -> Option<(AsyncRequestSerial, usize, bool)> {
    const FORMATS: [TypeHint; 7] = [
        TypeHint::Html,
        TypeHint::Plaintext,
        TypeHint::Image {
            extension_hint: Some("png"),
        },
        TypeHint::Image {
            extension_hint: Some("jpg"),
        },
        TypeHint::Image {
            extension_hint: Some("gif"),
        },
        TypeHint::Image {
            extension_hint: Some("webp"),
        },
        TypeHint::Image {
            extension_hint: Some("bmp"),
        },
    ];
    FORMATS
        .iter()
        .enumerate()
        .skip(start)
        .find_map(|(index, kind)| {
            if plain_only && *kind != TypeHint::Plaintext {
                return None;
            }
            event_loop
                .fetch_data_transfer(id, kind)
                .ok()
                .map(|serial| (serial, index, plain_only))
        })
}

fn prepare_clipboard_image(bytes: Vec<u8>) -> Option<InlineImage> {
    let mut reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let format = match reader.format()? {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        _ => return None,
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    reader.limits(limits);
    if bytes.len() <= MAX_PASTED_IMAGE && format != ImageFormat::Bmp {
        let (width, height) = reader.into_dimensions().ok()?;
        if width == 0 || height == 0 || width > 12_000 || height > 12_000 {
            return None;
        }
        return Some(InlineImage {
            format,
            bytes: bytes.into(),
        });
    }
    let original = reader.decode().ok()?;
    let mut target = original.width().max(original.height()).min(2560);
    for _ in 0..6 {
        let resized = original.thumbnail(target, target);
        let mut png = Cursor::new(Vec::new());
        resized.write_to(&mut png, image::ImageFormat::Png).ok()?;
        if png.get_ref().len() <= MAX_PASTED_IMAGE {
            return Some(InlineImage {
                format: ImageFormat::Png,
                bytes: png.into_inner().into(),
            });
        }
        let opaque = image::RgbImage::from_fn(resized.width(), resized.height(), |x, y| {
            use image::GenericImageView;
            let [r, g, b, alpha] = resized.get_pixel(x, y).0;
            let blend = |channel: u8| {
                let alpha = u16::from(alpha);
                ((u16::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8
            };
            image::Rgb([blend(r), blend(g), blend(b)])
        });
        for quality in [90, 80, 70] {
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode_image(&opaque)
                .ok()?;
            if jpeg.len() <= MAX_PASTED_IMAGE {
                return Some(InlineImage {
                    format: ImageFormat::Jpeg,
                    bytes: jpeg.into(),
                });
            }
        }
        target = (target * 3 / 4).max(1);
    }
    None
}

fn copy_selection(handle: &NodeHandle, event_loop: &dyn ActiveEventLoop, cut: bool) {
    let id = handle.node_id();
    let base = handle.doc();
    let Some(editor) = base
        .subdoc(id)
        .and_then(|doc| (doc as &dyn std::any::Any).downcast_ref::<EditorDocument>())
    else {
        return;
    };
    if editor.disabled {
        return;
    }
    let Some(html) = editor.editor.selected_html() else {
        return;
    };
    let plain = editor.editor.selected_text();
    drop(base);
    let data = DataTransferSendBuilder::new((plain, html))
        .with_type(TypeHint::Plaintext, |value, _| Some(value.0.clone()))
        .with_type(TypeHint::Html, |value, _| Some(value.1.clone()))
        .build();
    if event_loop.set_clipboard(data).is_ok()
        && cut
        && let Some(editor) = handle
            .doc_mut()
            .subdoc_mut(id)
            .and_then(|doc| (doc as &mut dyn std::any::Any).downcast_mut::<EditorDocument>())
    {
        editor.change(Editor::delete_selection);
    }
}

fn move_editor_focus(host: &NodeHandle, backwards: bool) {
    let mut base = host.doc_mut();
    let Some(node) = base
        .get_focussed_node_id()
        .filter(|id| *id == host.node_id())
        .and_then(|id| base.get_node(id))
    else {
        return;
    };
    let visible_focus_target = |candidate: &blitz_dom::Node| {
        if !candidate.is_focussable()
            || candidate.attr(LocalName::from("aria-disabled")) == Some("true")
        {
            return false;
        }
        let mut ancestor = Some(candidate);
        while let Some(node) = ancestor {
            if node.attr(LocalName::from("hidden")).is_some()
                || node.attr(LocalName::from("inert")).is_some()
                || node.attr(LocalName::from("aria-hidden")) == Some("true")
            {
                return false;
            }
            ancestor = node.parent.and_then(|id| base.get_node(id));
        }
        base.get_client_bounding_rect(candidate.id)
            .is_some_and(|r| r.width > 0.0 && r.height > 0.0)
    };
    let target = if backwards {
        base.prev_node(node, visible_focus_target)
    } else {
        base.next_node(node, visible_focus_target)
    };
    if let Some(target) = target {
        base.set_focus_to(target);
        base.shell_provider.request_redraw();
    }
}

fn use_rich_window_events(
    host: Signal<Option<std::rc::Rc<MountedData>>>,
    send: UnboundedSender<Command>,
) {
    let mut modifiers = ModifiersState::empty();
    let mut pending = None;
    dioxus_native::use_window_event(move |event, event_loop| {
        let mount = host.peek();
        let handle = mount
            .as_ref()
            .and_then(|host| host.downcast::<NodeHandle>());
        let editor_focused = || {
            handle.is_some_and(|handle| {
                handle
                    .try_doc()
                    .is_some_and(|doc| doc.get_focussed_node_id() == Some(handle.node_id()))
            })
        };
        match event {
            WindowEvent::ModifiersChanged(current) => modifiers = current.state(),
            WindowEvent::RedrawRequested if editor_focused() => {
                let Some(handle) = handle else { return };
                let mut parent = handle.doc_mut();
                let id = handle.node_id();
                if let Some(rect) = parent.get_client_bounding_rect(id)
                    && rect.height > 0.0
                    && let Some(child) = parent.subdoc_mut(id)
                    && let Some(editor) =
                        (child as &mut dyn std::any::Any).downcast_mut::<EditorDocument>()
                {
                    editor.after_layout(rect);
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && (modifiers.control_key() || modifiers.meta_key())
                    && !modifiers.alt_key()
                    && editor_focused() =>
            {
                if let WinitKey::Character(key) = &event.logical_key {
                    if key.eq_ignore_ascii_case("v") {
                        pending =
                            event_loop.clipboard().ok().flatten().and_then(|id| {
                                request_paste(event_loop, id, modifiers.shift_key(), 0)
                            });
                    } else if let Some(handle) = handle
                        && (key.eq_ignore_ascii_case("c") || key.eq_ignore_ascii_case("x"))
                    {
                        copy_selection(handle, event_loop, key.eq_ignore_ascii_case("x"));
                    }
                }
            }
            WindowEvent::DataTransferReceived { id, serial, value } => {
                let Some((request, index, plain_only)) = pending else {
                    return;
                };
                if *serial != request {
                    return;
                }
                if !editor_focused() {
                    pending = None;
                    return;
                }
                let result = match value.type_().hint() {
                    Some(TypeHint::Html) => value.try_as_bytes().and_then(|bytes| {
                        String::from_utf8(bytes)
                            .map(Command::PasteHtml)
                            .map_err(std::io::Error::other)
                    }),
                    Some(TypeHint::Image { .. }) => match value.try_as_bytes() {
                        Ok(bytes) => {
                            let sender = send.clone();
                            pending = None;
                            spawn(async move {
                                if let Ok(Some(image)) = tokio::task::spawn_blocking(move || {
                                    prepare_clipboard_image(bytes)
                                })
                                .await
                                {
                                    let _ = sender.unbounded_send(Command::PasteImage(image));
                                }
                            });
                            return;
                        }
                        Err(error) => Err(error),
                    },
                    _ => value.try_as_string().map(Command::PasteText),
                };
                match result {
                    Ok(command) => {
                        pending = None;
                        let _ = send.unbounded_send(command);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => pending = request_paste(event_loop, *id, plain_only, index + 1),
                }
            }
            _ => {}
        }
    });
}

type Latest = Arc<std::sync::Mutex<Option<String>>>;
/// 挂载中的一个编辑区：(标识, content, seen, 最新内容)。
type MountedEditor = (usize, Signal<String>, Signal<String>, Latest);

thread_local! {
    static EDITORS: std::cell::RefCell<Vec<MountedEditor>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 把编辑区中还没写回 `content` 的最新内容立即写回。
///
/// 编辑区在 Blitz 子文档中处理按键，再经通道和协程更新 `content`。Ctrl+Enter 等快捷键的
/// 处理函数可能先于协程运行，发信和保存前先调用这里，读到的才是屏幕上的内容。
pub fn flush() {
    let editors = EDITORS.with_borrow(|editors| editors.clone());
    for (_, mut content, mut seen, latest) in editors {
        let html = latest.lock().unwrap().take();
        if let Some(html) = html {
            seen.set(html.clone());
            content.set(html);
        }
    }
}

#[component]
pub fn RichComposer(props: ComposerProps) -> Element {
    let mut content = props.content;
    let mut seen = use_signal(|| content.peek().clone());
    let latest = use_hook(Latest::default);
    let pending = latest.clone();
    let snapshots = use_coroutine(move |mut snapshots: UnboundedReceiver<String>| {
        let pending = pending.clone();
        async move {
            while snapshots.next().await.is_some() {
                // 发信或保存前可能已由 `flush` 写回，这时什么也不做。
                let html = pending.lock().unwrap().take();
                if let Some(html) = html {
                    seen.set(html.clone());
                    content.set(html);
                }
            }
        }
    });
    let registered = latest.clone();
    let key = use_hook(move || {
        let key = Arc::as_ptr(&registered) as usize;
        EDITORS.with_borrow_mut(|editors| editors.push((key, content, seen, registered)));
        key
    });
    use_drop(move || EDITORS.with_borrow_mut(|editors| editors.retain(|e| e.0 != key)));
    let (send, doc) = use_hook(|| {
        let (send, receive) = unbounded();
        let document =
            EditorDocument::new(&content.peek(), receive, snapshots.tx(), latest.clone());
        (send, SubDocumentAttr::new(document))
    });
    let external = send.clone();
    use_effect(move || {
        let html = content();
        if html != *seen.peek() {
            seen.set(html.clone());
            let _ = external.unbounded_send(Command::Replace(html));
        }
    });
    let disabled = props.disabled;
    let sync_disabled = send.clone();
    use_effect(use_reactive!(|disabled| {
        let _ = sync_disabled.unbounded_send(Command::Disabled(disabled));
    }));
    let focus = send.clone();
    let blur = send.clone();
    let mut link_open = use_signal(|| false);
    let mut link_url = use_signal(String::new);
    let mut link_input = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut editor_host = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_rich_window_events(editor_host, send.clone());
    let link_sender = send.clone();
    let close_link = move || {
        let mut link_open = link_open;
        link_open.set(false);
        if let Some(editor) = editor_host.peek().clone() {
            spawn(async move {
                let _ = editor.set_focus(true).await;
            });
        }
    };
    let parsed_url = blitz_traits::net::Url::parse(link_url.read().trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "https" | "http" | "mailto"));
    let can_link = !disabled && parsed_url.is_some();
    let apply_link = move || {
        if let Some(url) = parsed_url.as_ref() {
            let _ = link_sender.unbounded_send(Command::Link(url.to_string()));
            close_link();
        }
    };
    let apply_key = apply_link.clone();
    let tool = |label: &'static str, icon: Element, format| {
        let send = send.clone();
        rsx! { button { class: "tool", r#type: "button", disabled, aria_label: label, title: label,
            onmousedown: move |event| event.prevent_default(),
            onclick: move |_| { let _ = send.unbounded_send(Command::Format(format)); },
            {icon}
        } }
    };
    // 与 WebView 写信框一样：正文为空时显示提示，下方附发信时同时发送的纯文本版本。
    let plain = crate::mail_html::html_to_text(&content.read());
    let empty = plain.trim().is_empty() && !content.read().contains("<img");
    rsx! {
        div { class: "composer-pane",
            div { class: "toolbar", role: "toolbar", aria_label: tr("格式", "Formatting"),
                {tool(tr("粗体", "Bold"), rsx! { "B" }, Format::Mark(Mark::Bold))}
                {tool(tr("斜体", "Italic"), rsx! { span { class: "tool-i", "I" } }, Format::Mark(Mark::Italic))}
                {tool(tr("下划线", "Underline"), rsx! { span { class: "tool-u", "U" } }, Format::Mark(Mark::Underline))}
                span { class: "tool-sep" }
                {tool(tr("项目符号列表", "Bulleted list"), rsx! { Glyph { icon: Icon::BulletList } }, Format::List(ListKind::Bullet))}
                {tool(tr("编号列表", "Numbered list"), rsx! { Glyph { icon: Icon::NumberedList } }, Format::List(ListKind::Numbered))}
                span { class: "tool-sep" }
                button { class: if link_open() { "tool pressed" } else { "tool" }, r#type: "button", disabled,
                    aria_label: tr("链接", "Link"), title: tr("把选中文字设为链接", "Link the selected text"),
                    aria_expanded: "{link_open()}",
                    onmousedown: move |event| event.prevent_default(),
                    onclick: move |_| {
                        if link_open() {
                            close_link();
                        } else {
                            link_open.set(true);
                            if let Some(input) = link_input.peek().clone() {
                                spawn(async move {
                                    tokio::time::sleep(std::time::Duration::from_millis(16)).await;
                                    let _ = input.set_focus(true).await;
                                });
                            }
                        }
                    },
                    Glyph { icon: Icon::Link }
                }
                {tool(tr("清除格式", "Clear formatting"), rsx! { Glyph { icon: Icon::ClearFormat } }, Format::Clear)}
            }
            div { class: "link-pop", hidden: !link_open(),
                input { class: "link-input", disabled: !link_open(),
                    aria_label: tr("链接地址", "Link address"), placeholder: "https://",
                    onmounted: move |event| link_input.set(Some(event.data())),
                    oninput: move |event| link_url.set(event.value()),
                    onkeydown: move |event| match event.key() {
                        Key::Named(NamedKey::Enter) => { event.prevent_default(); event.stop_propagation(); apply_key(); }
                        Key::Named(NamedKey::Escape) => { event.prevent_default(); event.stop_propagation(); close_link(); }
                        _ => {}
                    },
                }
                button { class: "primary", r#type: "button", disabled: !link_open() || !can_link, onclick: move |_| apply_link(), {tr("添加链接", "Add link")} }
                button { class: "ghost", r#type: "button", disabled: !link_open(), onclick: move |_| close_link(), {tr("取消", "Cancel")} }
            }
            div { class: "native-editor-wrap",
            web-view { id: EDITOR_ID, class: "native-rich-editor", role: "textbox", tabindex: if disabled { "-1" } else { "0" },
                "aria-label": tr("邮件正文", "Message body"), "aria-multiline": "true", "aria-disabled": "{disabled}",
                "__webview_document": doc,
                onkeydown: move |event| {
                    if disabled || event.is_composing() || event.key() != Key::Named(NamedKey::Tab)
                        || event.modifiers().intersects(DomModifiers::CONTROL | DomModifiers::META | DomModifiers::ALT)
                    {
                        return;
                    }
                    let Some(host) = editor_host.peek().as_ref().and_then(|mount| mount.downcast::<NodeHandle>()).cloned() else { return };
                    let backwards = event.modifiers().contains(DomModifiers::SHIFT);
                    event.prevent_default();
                    // 子文档会接住按键，焦点顺序由外层文档处理。
                    spawn(async move { move_editor_focus(&host, backwards); });
                },
                onfocus: move |_| { let _ = focus.unbounded_send(Command::Focus(true)); },
                onblur: move |_| { let _ = blur.unbounded_send(Command::Focus(false)); },
                onmounted: move |event| {
                    editor_host.set(Some(event.data()));
                    if let Some(mount) = props.on_mount { mount.call(event.data()); }
                },
            }
            if empty {
                span { class: "native-editor-placeholder", aria_hidden: "true", {tr("在这里写信…", "Write your message…")} }
            }
            }
            details { class: "plain",
                summary { title: tr("发信时同时附上的纯文本版本", "The plain-text version sent along with the message"), {t!("纯文本预览 · {} 字", "Plain-text preview · {} characters", plain.chars().count())} }
                pre { "{plain}" }
            }
        }
    }
}
