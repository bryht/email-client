//! 不依赖浏览器的写信框文档模型。
//!
//! 现在的写信框由 contenteditable 保存内容；换成纯 Rust 后，内容、选区和输入法状态都要由
//! 应用自己保存。这里是最小可用的模型：写信框只允许的那些格式（段落、粗体、斜体、下划线、
//! 链接、项目/编号列表、引用、内嵌图片、落款），各方案读同一个模型、画同一个状态，便于对比。

mod editor;
pub use editor::{Editor, ListKind, Mark};

use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InlineImage {
    pub format: ImageFormat,
    pub bytes: Arc<[u8]>,
}

impl InlineImage {
    fn from_data_url(src: &str) -> Option<Self> {
        use base64::Engine;
        let (meta, encoded) = src.trim().strip_prefix("data:")?.split_once(',')?;
        let mut meta = meta.split(';');
        let mime = meta.next()?.trim().to_ascii_lowercase();
        if !meta.any(|parameter| parameter.trim() == "base64") {
            return None;
        }
        let format = match mime.strip_prefix("image/")? {
            "png" => ImageFormat::Png,
            "jpeg" | "jpg" => ImageFormat::Jpeg,
            "gif" => ImageFormat::Gif,
            "webp" => ImageFormat::Webp,
            "bmp" => ImageFormat::Bmp,
            _ => return None,
        };
        let encoded: String = encoded
            .chars()
            .filter(|ch| !ch.is_ascii_whitespace())
            .collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        Some(Self {
            format,
            bytes: bytes.into(),
        })
    }

    fn data_url(&self) -> String {
        use base64::Engine;
        let mime = match self.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Gif => "gif",
            ImageFormat::Webp => "webp",
            ImageFormat::Bmp => "bmp",
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        format!("data:image/{mime};base64,{encoded}")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub link: Option<String>,
    /// 输入法尚未确认的文字。
    pub preedit: bool,
    /// 处在选区中。
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockKind {
    Paragraph,
    /// 没有段距的一行（`<div>`）。Chromium 的 contenteditable 在回车退出列表时生成它。
    Div,
    Bullet,
    Numbered(u32),
    Quote,
    Signature,
    /// 写信框只保留内嵌 data: 图片。
    Image {
        image: InlineImage,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: BlockKind,
    pub runs: Vec<Run>,
}

impl Block {
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
    /// 是否是列表中的第一项 / 最后一项由调用方结合前后块判断。
    pub fn is_list(&self) -> bool {
        matches!(self.kind, BlockKind::Bullet | BlockKind::Numbered(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub blocks: Vec<Block>,
}

/// 光标所在位置：块序号 + 块内字节偏移（偏移落在 UTF-8 字符边界上）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pos {
    pub block: usize,
    pub offset: usize,
}

/// 要画出来的编辑状态。
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    /// 选中一段文字（同一块内）。
    Selection { start: Pos, end: Pos },
    /// 在 `at` 处插入输入法候选文字，光标在候选文字末尾。
    Ime { at: Pos, preedit: String },
}

/// 已应用编辑状态的文档：选区和预编辑文字都拆成了带标记的文字段，光标位置单独给出。
#[derive(Clone, Debug)]
pub struct View {
    pub doc: Doc,
    pub caret: Option<Pos>,
}

impl Doc {
    pub fn parse_html(html: &str) -> Doc {
        let dom = html5ever::parse_document(RcDom::default(), Default::default())
            .from_utf8()
            .read_from(&mut html.as_bytes())
            .unwrap();
        let mut doc = Doc::default();
        walk_blocks(&dom.document, &mut doc, None);
        doc
    }

    /// 找到 `needle` 第一次出现的位置（起点）。
    pub fn find(&self, needle: &str) -> Option<Pos> {
        self.blocks
            .iter()
            .enumerate()
            .find_map(|(i, b)| b.text().find(needle).map(|offset| Pos { block: i, offset }))
    }

    pub fn overlay_from_state(&self, state: &serde_json::Value) -> Overlay {
        match state["kind"].as_str().unwrap() {
            "selection" => {
                let t = state["text"].as_str().unwrap();
                let start = self.find(t).expect("selection text");
                Overlay::Selection {
                    start,
                    end: Pos {
                        block: start.block,
                        offset: start.offset + t.len(),
                    },
                }
            }
            _ => {
                let after = state["after"].as_str().unwrap();
                let p = self.find(after).expect("ime anchor");
                Overlay::Ime {
                    at: Pos {
                        block: p.block,
                        offset: p.offset + after.len(),
                    },
                    preedit: state["preedit"].as_str().unwrap().to_owned(),
                }
            }
        }
    }

    pub fn view(&self, overlay: &Overlay) -> View {
        let mut doc = self.clone();
        match overlay {
            Overlay::Selection { start, end } => {
                let b = &mut doc.blocks[start.block];
                b.runs = mark_range(&b.runs, start.offset, end.offset);
                View { doc, caret: None }
            }
            Overlay::Ime { at, preedit } => {
                let b = &mut doc.blocks[at.block];
                b.runs = insert_preedit(&b.runs, at.offset, preedit);
                View {
                    doc,
                    caret: Some(Pos {
                        block: at.block,
                        offset: at.offset + preedit.len(),
                    }),
                }
            }
        }
    }

    /// 序列化回写信框允许的 HTML（发信和保存草稿用）。
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        let mut open_list: Option<&str> = None;
        for b in &self.blocks {
            let want = match b.kind {
                BlockKind::Bullet => Some("ul"),
                BlockKind::Numbered(_) => Some("ol"),
                _ => None,
            };
            if open_list != want {
                if let Some(l) = open_list {
                    out += &format!("</{l}>");
                }
                if let Some(l) = want {
                    out += &format!("<{l}>");
                }
                open_list = want;
            }
            let inner: String = b
                .runs
                .iter()
                .map(|run| run_html(run).replace('\n', "<br>"))
                .collect();
            match &b.kind {
                BlockKind::Paragraph => out += &format!("<p>{inner}</p>"),
                BlockKind::Div => out += &format!("<div>{inner}</div>"),
                BlockKind::Bullet | BlockKind::Numbered(_) => out += &format!("<li>{inner}</li>"),
                BlockKind::Quote => out += &format!("<blockquote>{inner}</blockquote>"),
                BlockKind::Signature => {
                    out += &format!("<p class=\"parley-signature\">{inner}</p>")
                }
                BlockKind::Image { image } => {
                    out += &format!("<p><img src=\"{}\" alt=\"\"></p>", image.data_url())
                }
            }
        }
        if let Some(l) = open_list {
            out += &format!("</{l}>");
        }
        out
    }
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn run_html(r: &Run) -> String {
    let mut s = escape(&r.text);
    let st = &r.style;
    if st.bold {
        s = format!("<b>{s}</b>");
    }
    if st.italic {
        s = format!("<i>{s}</i>");
    }
    if st.underline {
        s = format!("<u>{s}</u>");
    }
    if let Some(href) = &st.link {
        s = format!(
            "<a href=\"{}\">{s}</a>",
            escape(href).replace('"', "&quot;")
        );
    }
    s
}

pub(crate) fn split_runs(runs: &[Run], at: usize) -> (Vec<Run>, Vec<Run>) {
    let (mut left, mut right) = (vec![], vec![]);
    let mut pos = 0;
    for r in runs {
        let end = pos + r.text.len();
        if end <= at {
            left.push(r.clone());
        } else if pos >= at {
            right.push(r.clone());
        } else {
            let cut = at - pos;
            left.push(Run {
                text: r.text[..cut].into(),
                style: r.style.clone(),
            });
            right.push(Run {
                text: r.text[cut..].into(),
                style: r.style.clone(),
            });
        }
        pos = end;
    }
    (left, right)
}

pub(crate) fn mark_range(runs: &[Run], start: usize, end: usize) -> Vec<Run> {
    let (left, rest) = split_runs(runs, start);
    let (mut mid, right) = split_runs(&rest, end - start);
    for r in &mut mid {
        r.style.selected = true;
    }
    [left, mid, right].concat()
}

pub(crate) fn insert_preedit(runs: &[Run], at: usize, text: &str) -> Vec<Run> {
    let (left, right) = split_runs(runs, at);
    let style = left
        .last()
        .map(|r| Style {
            preedit: true,
            link: None,
            ..r.style.clone()
        })
        .unwrap_or(Style {
            preedit: true,
            ..Default::default()
        });
    [
        left,
        vec![Run {
            text: text.into(),
            style,
        }],
        right,
    ]
    .concat()
}

fn attr(node: &Handle, name: &str) -> Option<String> {
    if let NodeData::Element { attrs, .. } = &node.data {
        attrs
            .borrow()
            .iter()
            .find(|a| &*a.name.local == name)
            .map(|a| a.value.to_string())
    } else {
        None
    }
}

fn walk_blocks(node: &Handle, doc: &mut Doc, list: Option<(&str, &mut u32)>) {
    let mut list = list;
    let mut loose_runs = Vec::new();
    let mut loose_images = Vec::new();
    for child in node.children.borrow().iter() {
        let is_block = match &child.data {
            NodeData::Document => true,
            NodeData::Element { name, .. } => matches!(
                &*name.local,
                "html" | "head" | "body" | "p" | "div" | "ol" | "ul" | "li" | "blockquote"
            ),
            _ => false,
        };
        if !is_block {
            inline_node(child, Style::default(), &mut loose_runs, &mut loose_images);
            continue;
        }
        push_blocks(
            doc,
            BlockKind::Paragraph,
            &mut loose_runs,
            &mut loose_images,
            false,
        );
        match &child.data {
            NodeData::Element { name, .. } => {
                let tag = &*name.local;
                match tag {
                    tag @ ("p" | "div") => {
                        let mut runs = vec![];
                        let mut images = vec![];
                        walk_inline(child, Style::default(), &mut runs, &mut images);
                        let kind = if attr(child, "class").is_some_and(|c| {
                            // 后者是改名前（Letterdesk）保存的草稿。
                            c.contains("parley-signature") || c.contains("letterdesk-signature")
                        }) {
                            BlockKind::Signature
                        } else if tag == "div" {
                            BlockKind::Div
                        } else {
                            BlockKind::Paragraph
                        };
                        push_blocks(doc, kind, &mut runs, &mut images, true);
                    }
                    "ul" => walk_blocks(child, doc, Some(("ul", &mut 0))),
                    "ol" => walk_blocks(child, doc, Some(("ol", &mut 0))),
                    "li" => {
                        let mut runs = vec![];
                        let mut images = vec![];
                        walk_inline(child, Style::default(), &mut runs, &mut images);
                        let kind = match &mut list {
                            Some(("ol", n)) => {
                                **n += 1;
                                BlockKind::Numbered(**n)
                            }
                            _ => BlockKind::Bullet,
                        };
                        push_blocks(doc, kind, &mut runs, &mut images, true);
                    }
                    "blockquote" => {
                        let mut runs = vec![];
                        let mut images = vec![];
                        walk_inline(child, Style::default(), &mut runs, &mut images);
                        push_blocks(doc, BlockKind::Quote, &mut runs, &mut images, true);
                    }
                    "html" | "body" => walk_blocks(child, doc, None),
                    _ => {}
                }
            }
            NodeData::Document => walk_blocks(child, doc, None),
            _ => {}
        }
    }
    push_blocks(
        doc,
        BlockKind::Paragraph,
        &mut loose_runs,
        &mut loose_images,
        false,
    );
}

type PositionedImage = (usize, InlineImage);

fn push_blocks(
    doc: &mut Doc,
    kind: BlockKind,
    runs: &mut Vec<Run>,
    images: &mut Vec<PositionedImage>,
    keep_empty: bool,
) {
    let keep_empty = keep_empty && images.is_empty();
    let mut remaining = std::mem::take(runs).into_iter();
    let mut previous = 0;
    for (index, image) in images.drain(..) {
        let runs: Vec<_> = remaining.by_ref().take(index - previous).collect();
        if runs.iter().any(|run| !run.text.trim().is_empty()) {
            doc.blocks.push(Block {
                kind: kind.clone(),
                runs,
            });
        }
        doc.blocks.push(Block {
            kind: BlockKind::Image { image },
            runs: Vec::new(),
        });
        previous = index;
    }
    let runs: Vec<_> = remaining.collect();
    if keep_empty || runs.iter().any(|run| !run.text.trim().is_empty()) {
        doc.blocks.push(Block { kind, runs });
    }
}

fn walk_inline(
    node: &Handle,
    style: Style,
    runs: &mut Vec<Run>,
    images: &mut Vec<PositionedImage>,
) {
    for child in node.children.borrow().iter() {
        inline_node(child, style.clone(), runs, images);
    }
}

fn inline_node(
    child: &Handle,
    style: Style,
    runs: &mut Vec<Run>,
    images: &mut Vec<PositionedImage>,
) {
    match &child.data {
        NodeData::Text { contents } => {
            let text = contents.borrow().to_string();
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = if contents.borrow().starts_with(char::is_whitespace) && !runs.is_empty() {
                format!(" {text}")
            } else {
                text
            };
            let text = if contents.borrow().ends_with(char::is_whitespace) && !text.is_empty() {
                format!("{text} ")
            } else {
                text
            };
            if text.is_empty() {
                return;
            }
            let after_image = images.last().is_some_and(|(index, _)| *index == runs.len());
            match runs.last_mut() {
                Some(last) if !after_image && last.style == style => last.text += &text,
                _ => runs.push(Run {
                    text,
                    style: style.clone(),
                }),
            }
        }
        NodeData::Element { name, .. } => {
            let mut s = style.clone();
            match &*name.local {
                "b" | "strong" => s.bold = true,
                "i" | "em" => s.italic = true,
                "u" => s.underline = true,
                "a" => s.link = attr(child, "href"),
                "img" => {
                    if let Some(src) = attr(child, "src")
                        && let Some(image) = InlineImage::from_data_url(&src)
                    {
                        images.push((runs.len(), image));
                    }
                    return;
                }
                "br" => {
                    runs.push(Run {
                        text: "\n".into(),
                        style: style.clone(),
                    });
                    return;
                }
                _ => {}
            }
            walk_inline(child, s, runs, images);
        }
        _ => {}
    }
}

/// 把带编辑标记的视图转换成 HTML（方案 A：交给 HTML/CSS 引擎排版时用）。
/// 选区、预编辑文字和光标分别变成带类名的 span，由页面样式画出来。
pub fn view_to_html(view: &View) -> String {
    let mut out = String::new();
    let mut open_list: Option<&str> = None;
    for (bi, b) in view.doc.blocks.iter().enumerate() {
        let want = match b.kind {
            BlockKind::Bullet => Some("ul"),
            BlockKind::Numbered(_) => Some("ol"),
            _ => None,
        };
        if open_list != want {
            if let Some(l) = open_list {
                out += &format!("</{l}>");
            }
            if let Some(l) = want {
                out += &format!("<{l}>");
            }
            open_list = want;
        }
        // 光标落在文字段中间时先拆开，光标 span 才能插在正确位置。
        let caret = view.caret.filter(|c| c.block == bi).map(|c| c.offset);
        let runs = match caret {
            Some(c) => {
                let (l, r) = split_runs(&b.runs, c);
                [l, r].concat()
            }
            None => b.runs.clone(),
        };
        const CARET: &str = "<span id=\"ld-caret\" class=\"ld-caret\"></span>";
        let mut inner = String::new();
        let mut pos = 0;
        let mut caret_done = false;
        for r in runs.iter().filter(|r| !r.text.is_empty()) {
            if caret == Some(pos) && !caret_done {
                inner += CARET;
                caret_done = true;
            }
            let mut h = run_html(r);
            if r.style.selected {
                h = format!("<span class=\"ld-sel\">{h}</span>");
            }
            if r.style.preedit {
                h = format!("<span class=\"ld-preedit\">{h}</span>");
            }
            inner += &h;
            pos += r.text.len();
        }
        if pos == 0 {
            // 空块没有行框，放一个零宽空格撑出一行高，光标才有位置。
            inner += "\u{200B}";
        }
        if caret.is_some() && !caret_done {
            inner += CARET;
        }
        let data = format!(" data-b=\"{bi}\"");
        match &b.kind {
            BlockKind::Paragraph => out += &format!("<p{data}>{inner}</p>"),
            BlockKind::Div => out += &format!("<div{data}>{inner}</div>"),
            BlockKind::Bullet | BlockKind::Numbered(_) => out += &format!("<li{data}>{inner}</li>"),
            BlockKind::Quote => out += &format!("<blockquote{data}>{inner}</blockquote>"),
            BlockKind::Signature => {
                out += &format!("<p class=\"parley-signature\"{data}>{inner}</p>")
            }
            BlockKind::Image { image } => {
                let c = if caret.is_some() { CARET } else { "" };
                out += &format!(
                    "<p{data}>{c}<img src=\"{}\" alt=\"\"></p>",
                    image.data_url()
                )
            }
        }
    }
    if let Some(l) = open_list {
        out += &format!("</{l}>");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips() {
        let html = "<p>Hi <b>Maya</b>,</p><ul><li>one</li><li>two</li></ul><ol><li>a</li></ol><blockquote>q</blockquote><p class=\"parley-signature\">— Lin</p>";
        let doc = Doc::parse_html(html);
        assert_eq!(doc.blocks.len(), 6);
        assert_eq!(doc.blocks[3].kind, BlockKind::Numbered(1));
        assert_eq!(doc.to_html(), html);
    }

    #[test]
    fn preserves_legacy_drafts_with_unwrapped_text_and_line_breaks() {
        let doc =
            Doc::parse_html("Hi <strong>Maya</strong>,<br>Thursday works.<p>See you then.</p>");
        assert_eq!(
            doc.to_html(),
            "<p>Hi <b>Maya</b>,<br>Thursday works.</p><p>See you then.</p>"
        );
    }

    #[test]
    fn pastes_and_clears_rich_content_without_losing_surrounding_text() {
        let mut editor = Editor::new(Doc::parse_html("<p>Before after</p>"));
        let position = Pos {
            block: 0,
            offset: "Before ".len(),
        };
        editor.set_caret(position, false);
        editor.insert_fragment(Doc::parse_html("<em>inserted </em>"));
        assert_eq!(editor.doc.to_html(), "<p>Before <i>inserted </i>after</p>");
        editor.set_caret(position, true);
        editor.clear_formatting();
        assert_eq!(editor.doc.to_html(), "<p>Before inserted after</p>");
        editor.undo();
        assert_eq!(editor.doc.to_html(), "<p>Before <i>inserted </i>after</p>");
    }

    #[test]
    fn a_new_paragraph_does_not_extend_the_previous_link() {
        let mut editor = Editor::new(Doc::parse_html(
            r#"<p><a href="https://example.com">Schedule</a></p>"#,
        ));
        editor.move_block_edge(true, false);
        editor.enter();
        editor.commit("Thanks");
        assert_eq!(
            editor.doc.to_html(),
            r#"<p><a href="https://example.com">Schedule</a></p><p>Thanks</p>"#,
        );
    }

    #[test]
    fn restores_existing_images_in_order_with_their_original_format() {
        let doc = Doc::parse_html(
            r#"<p>Before <img src="data:image/jpeg;base64,YQ=="> after</p><p><img src="data:image/png;base64,Yg=="></p>"#,
        );
        let expected = concat!(
            "<p>Before </p><p><img src=\"data:image/jpeg;base64,YQ==\" alt=\"\"></p>",
            "<p> after</p><p><img src=\"data:image/png;base64,Yg==\" alt=\"\"></p>",
        );
        assert_eq!(doc.to_html(), expected);
        let restored = Doc::parse_html(expected);
        assert!(matches!(
            &restored.blocks[1].kind,
            BlockKind::Image { image } if image.format == ImageFormat::Jpeg && &*image.bytes == b"a"
        ));
        assert!(matches!(
            &restored.blocks[3].kind,
            BlockKind::Image { image } if image.format == ImageFormat::Png && &*image.bytes == b"b"
        ));
    }

    #[test]
    fn copies_only_the_selected_text_and_its_formatting() {
        let mut editor = Editor::new(Doc::parse_html(
            "<p>Use <b>this</b></p><p><i>text</i> here</p>",
        ));
        assert_eq!(editor.selected_html(), None);
        editor.set_caret(
            Pos {
                block: 0,
                offset: 4,
            },
            false,
        );
        editor.set_caret(
            Pos {
                block: 1,
                offset: 4,
            },
            true,
        );
        assert_eq!(editor.selected_text(), "this\ntext");
        assert_eq!(
            editor.selected_html().as_deref(),
            Some("<p><b>this</b></p><p><i>text</i></p>"),
        );
    }

    #[test]
    fn overlays_split_runs() {
        let doc = Doc::parse_html("<p>Thanks for the <b>rollout plan</b> today</p>");
        let sel =
            doc.overlay_from_state(&serde_json::json!({"kind":"selection","text":"rollout plan"}));
        let v = doc.view(&sel);
        assert!(
            v.doc.blocks[0]
                .runs
                .iter()
                .any(|r| r.style.selected && r.style.bold && r.text == "rollout plan")
        );
        let ime = doc.overlay_from_state(
            &serde_json::json!({"kind":"ime","after":"today","preedit":"你好"}),
        );
        let v = doc.view(&ime);
        assert_eq!(
            v.doc.blocks[0].text(),
            "Thanks for the rollout plan today你好"
        );
        assert_eq!(
            v.caret,
            Some(Pos {
                block: 0,
                offset: v.doc.blocks[0].text().len()
            })
        );
    }
}
