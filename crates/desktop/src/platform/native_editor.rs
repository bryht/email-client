//! Blitz 子文档内的原生写信框。Rust 的编辑器模型保有文字、格式、光标与选区。
use crate::composer::{ComposerProps, EDITOR_ID};
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use blitz_dom::{DocGuard, DocGuardMut, Document, DocumentConfig, LocalName, NodeId};
use blitz_html::HtmlDocument;
use blitz_traits::events::{BlitzImeEvent, BlitzKeyEvent, MouseEventButton, UiEvent};
use dioxus::prelude::*;
use dioxus_native::SubDocumentAttr;
use editor_model::{Doc, Editor, ListKind, Mark, Pos, view_to_html};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use keyboard_types::{Key as NativeKey, Modifiers, NamedKey as NativeNamedKey};
use std::task::{Context, Poll};

const PAGE: &str = "<!doctype html><meta charset='utf-8'><style>
:root { color-scheme:light dark; font:14.5px/1.6 system-ui, 'Segoe UI', sans-serif }
body { margin:0; color:#1d2125; background:#fff; cursor:text }
@media (prefers-color-scheme:dark) { body { color:#e5e8e6; background:#1c201f } }
main { padding:14px 16px; white-space:pre-wrap; overflow-wrap:anywhere; min-height:180px }
p, ul, ol, blockquote { margin-top:0; margin-bottom:10px }
.ld-sel { background:#80bd9d; color:#17251c }
.ld-preedit { text-decoration:underline }
.ld-caret { display:inline-block; width:0; height:1.1em; border-left:1px solid currentColor;
  vertical-align:-.15em; pointer-events:none; animation:caret-blink 1s step-end infinite }
@keyframes caret-blink { 50% { opacity:0 } }
</style><main></main>";

#[derive(Clone, Copy)]
enum Format {
    Mark(Mark),
    List(ListKind),
}

enum Command {
    Format(Format),
    Replace(String),
    Focus(bool),
    Disabled(bool),
}

struct EditorDocument {
    html: HtmlDocument,
    root: NodeId,
    editor: Editor,
    drag: bool,
    focused: bool,
    disabled: bool,
    input: UnboundedReceiver<Command>,
    snapshots: UnboundedSender<String>,
}

impl EditorDocument {
    fn new(
        html: &str,
        input: UnboundedReceiver<Command>,
        snapshots: UnboundedSender<String>,
    ) -> Self {
        let document = HtmlDocument::from_html(
            PAGE,
            DocumentConfig {
                html_parser_provider: Some(std::sync::Arc::new(blitz_html::HtmlProvider)),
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
            input,
            snapshots,
        };
        this.render();
        this
    }

    fn render(&mut self) {
        let mut view = self.editor.view();
        if !self.focused {
            view.caret = None;
        }
        self.html
            .mutate()
            .set_inner_html(self.root, &view_to_html(&view));
        self.html.shell_provider.request_redraw();
    }

    fn change(&mut self, apply: impl FnOnce(&mut Editor)) {
        let old = self.editor.doc.clone();
        apply(&mut self.editor);
        if self.editor.doc != old {
            let html = crate::mail_html::clean_composer_html(&self.editor.doc.to_html());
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
        }
        self.render();
    }

    fn position(&self, x: f32, y: f32) -> Option<Pos> {
        let view = self.editor.view();
        let make_pos = |block: usize, offset: usize| {
            let caret = view.caret.filter(|p| self.focused && p.block == block);
            let offset = caret.filter(|p| offset > p.offset).map_or(offset, |p| {
                offset.saturating_sub('\u{fffc}'.len_utf8()).max(p.offset)
            });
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

    fn key(&mut self, event: BlitzKeyEvent) {
        if event.is_composing {
            return;
        }
        let shift = event.modifiers.contains(Modifiers::SHIFT);
        let command = event
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META);
        let word = event.modifiers.contains(Modifiers::CONTROL);
        if command && let NativeKey::Character(key) = &event.key {
            match key.to_ascii_lowercase().as_str() {
                "c" | "x" => {
                    let text = self.editor.selected_text();
                    if !text.is_empty() {
                        let _ = self.html.shell_provider.set_clipboard_text(text);
                    }
                    if key.eq_ignore_ascii_case("x") {
                        self.change(Editor::delete_selection);
                    }
                }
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
                },
                Command::Format(_) => {}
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

#[component]
pub fn RichComposer(props: ComposerProps) -> Element {
    let mut content = props.content;
    let mut seen = use_signal(|| content.peek().clone());
    let snapshots = use_coroutine(move |mut snapshots: UnboundedReceiver<String>| async move {
        while let Some(html) = snapshots.next().await {
            seen.set(html.clone());
            content.set(html);
        }
    });
    let (send, doc) = use_hook(|| {
        let (send, receive) = unbounded();
        let document = EditorDocument::new(&content.peek(), receive, snapshots.tx());
        (send, SubDocumentAttr::new(document))
    });
    let external = send.clone();
    use_effect(move || {
        let html = content();
        if html != *seen.peek() {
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
    let tool = |label: &'static str, icon: Element, format| {
        let send = send.clone();
        rsx! { button { class: "tool", r#type: "button", disabled, aria_label: label, title: label,
            onmousedown: move |event| event.prevent_default(),
            onclick: move |_| { let _ = send.unbounded_send(Command::Format(format)); },
            {icon}
        } }
    };
    rsx! {
        div { class: "composer-pane",
            div { class: "toolbar", role: "toolbar", aria_label: tr("格式", "Formatting"),
                {tool(tr("粗体", "Bold"), rsx! { "B" }, Format::Mark(Mark::Bold))}
                {tool(tr("斜体", "Italic"), rsx! { span { class: "tool-i", "I" } }, Format::Mark(Mark::Italic))}
                {tool(tr("下划线", "Underline"), rsx! { span { class: "tool-u", "U" } }, Format::Mark(Mark::Underline))}
                span { class: "tool-sep" }
                {tool(tr("项目符号列表", "Bulleted list"), rsx! { Glyph { icon: Icon::BulletList } }, Format::List(ListKind::Bullet))}
                {tool(tr("编号列表", "Numbered list"), rsx! { Glyph { icon: Icon::NumberedList } }, Format::List(ListKind::Numbered))}
            }
            web-view { id: EDITOR_ID, class: "native-rich-editor", role: "textbox", tabindex: if disabled { "-1" } else { "0" },
                aria_label: tr("邮件正文", "Message body"), aria_multiline: "true", aria_disabled: "{disabled}",
                "__webview_document": doc,
                onfocus: move |_| { let _ = focus.unbounded_send(Command::Focus(true)); },
                onblur: move |_| { let _ = blur.unbounded_send(Command::Focus(false)); },
                onmounted: move |event| if let Some(mount) = props.on_mount { mount.call(event.data()); },
            }
        }
    }
}
