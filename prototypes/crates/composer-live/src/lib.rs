//! 可交互的 Blitz 写信框。
//!
//! 内容、光标、选区、输入法状态都在 [`editor_model::Editor`] 里。每次变化后把编辑区重新生成为
//! HTML，用 `set_inner_html` 换掉 Blitz 文档里 `#ld-composer` 的子节点，再由 Blitz 增量重排、
//! 绘制。点击位置靠 Blitz 的命中测试（Parley 的字簇命中）换回模型里的块与偏移。
//!
//! 与窗口系统无关：窗口程序（`composer-live`）把 winit 事件换成 [`Input`]，脚本测试
//! （`composer-script`）直接构造 [`Input`]。两者走同一条路径。

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, LocalName, NodeId, QualName, ns};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use editor_model::{BlockKind, Doc, Editor, ListKind, Mark, Pos};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Backspace,
    Delete,
    Enter,
    Escape,
    /// 与 Ctrl 组合的字母键（小写）。
    Char(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Text(String),
    Key(Key, Mods),
    /// 输入法组字中的文字；光标为相对候选文字的字节偏移。
    Preedit(String, Option<usize>),
    Commit(String),
    MouseDown { x: f32, y: f32, shift: bool, clicks: u32 },
    MouseMove { x: f32, y: f32 },
    MouseUp,
}

/// 一次更新各阶段耗时（微秒）。
#[derive(Clone, Copy, Debug, Default)]
pub struct Timing {
    /// 模型操作 + 生成 HTML。
    pub model_us: u128,
    /// `set_inner_html` + 样式计算 + 排版。
    pub layout_us: u128,
    /// 绘制到像素缓冲（CPU 光栅化）。
    pub paint_us: u128,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub struct LiveComposer {
    doc: HtmlDocument,
    pub editor: Editor,
    composer: NodeId,
    tools: Vec<(NodeId, String)>,
    width: u32,
    height: u32,
    scale: f32,
    renderer: VelloCpuImageRenderer,
    buffer: Vec<u8>,
    dragging: bool,
    /// 上下移动时保持的横坐标（与浏览器一致）。
    sticky_x: Option<f32>,
    /// 没有系统剪贴板时（脚本测试）用的内部剪贴板。
    pub clipboard: String,
    pub last: Timing,
    pending_model_us: u128,
}

/// 编辑区用 pre-wrap 保留连续空格，块内文字与模型逐字节对应，命中偏移无需换算。
/// （浏览器的 contenteditable 用 &nbsp; 达到同样效果。）
const LIVE_CSS: &str = "<style>.editor { white-space: pre-wrap; cursor: text; } .ld-caret { pointer-events: none; }</style></head>";

/// CPU 光栅化器（多线程）。实测字形缓存反而更慢，默认关闭；`LD_GLYPH_CACHE=1` 打开以作对比。
fn new_renderer(width: u32, height: u32) -> VelloCpuImageRenderer {
    let mut r = VelloCpuImageRenderer::new(width, height);
    r.set_glyph_caching(std::env::var("LD_GLYPH_CACHE").is_ok_and(|v| v == "1"));
    r
}

impl LiveComposer {
    /// `template` 是带 `{{CONTENT}}` 的页面（`out/composer-template.html`），`content` 是草稿 HTML。
    /// `width`/`height` 是物理像素，`scale` 是系统缩放（Windows 150% 即 1.5）。
    pub fn new(template: &str, content: &str, width: u32, height: u32, scale: f32) -> Self {
        let page = template.replace("</head>", LIVE_CSS).replace("{{CONTENT}}", "");
        let config = DocumentConfig {
            viewport: Some(Viewport::new(width, height, scale, ColorScheme::Light)),
            net_provider: Some(Arc::new(email_blitz::DataUrlOnly)),
            base_url: Some("about:blank".into()),
            // 不设置时 set_inner_html 用空解析器，插入不了任何节点。
            html_parser_provider: Some(Arc::new(blitz_html::HtmlProvider)),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(&page, config);
        doc.resolve(0.0);
        let composer = doc.get_element_by_id("ld-composer").expect("#ld-composer");
        let tools = doc
            .query_selector_all("[data-cmd]")
            .unwrap()
            .into_iter()
            .map(|id| (id, doc.get_node(id).unwrap().attr(LocalName::from("data-cmd")).unwrap().to_owned()))
            .collect();
        let editor = Editor::new(Doc::parse_html(content));
        let mut c = LiveComposer {
            doc,
            editor,
            composer,
            tools,
            width,
            height,
            scale,
            renderer: new_renderer(width, height),
            buffer: vec![0; (width * height * 4) as usize],
            dragging: false,
            sticky_x: None,
            clipboard: String::new(),
            last: Timing::default(),
            pending_model_us: 0,
        };
        c.refresh();
        c
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        if (width, height, scale) == (self.width, self.height, self.scale) || width == 0 || height == 0 {
            return;
        }
        self.width = width;
        self.height = height;
        self.scale = scale;
        self.doc.set_viewport(Viewport::new(width, height, scale, ColorScheme::Light));
        self.renderer = new_renderer(width, height);
        self.buffer = vec![0; (width * height * 4) as usize];
        self.resolve();
    }

    fn base(&self) -> &BaseDocument {
        &self.doc
    }

    fn resolve(&mut self) {
        // 图片由网络层回送，消息处理完再排一次版。
        for _ in 0..2 {
            self.doc.handle_messages();
            self.doc.resolve(0.0);
        }
    }

    /// 按模型重新生成编辑区，并更新工具栏按钮的按下状态。
    pub fn refresh(&mut self) {
        let t0 = Instant::now();
        let html = editor_model::view_to_html(&self.editor.view());
        let style = self.editor.current_style();
        let block = &self.editor.doc.blocks[self.editor.caret().block].kind;
        let pressed: Vec<(NodeId, bool)> = self
            .tools
            .iter()
            .map(|(id, cmd)| {
                let on = match cmd.as_str() {
                    "bold" => style.bold,
                    "italic" => style.italic,
                    "underline" => style.underline,
                    "bullet" => matches!(block, BlockKind::Bullet),
                    "numbered" => matches!(block, BlockKind::Numbered(_)),
                    "link" => style.link.is_some(),
                    _ => false,
                };
                (*id, on)
            })
            .collect();
        let model_us = self.pending_model_us + t0.elapsed().as_micros();
        let t1 = Instant::now();
        {
            let mut m = self.doc.mutate();
            m.set_inner_html(self.composer, &html);
            let class = QualName::new(None, ns!(), LocalName::from("class"));
            for (id, on) in pressed {
                m.set_attribute(id, class.clone(), if on { "tool pressed" } else { "tool" });
            }
        }
        self.resolve();
        self.last = Timing { model_us, layout_us: t1.elapsed().as_micros(), paint_us: 0 };
        self.pending_model_us = 0;
    }

    /// 绘制当前页面，返回 RGBA（预乘 alpha；页面背景不透明）。
    pub fn render(&mut self) -> &[u8] {
        let t = Instant::now();
        let (w, h, scale) = (self.width, self.height, self.scale as f64);
        let doc: &mut BaseDocument = &mut self.doc;
        // render() 不会清掉上一帧的绘制命令，必须先 reset，否则命令逐帧累积、绘制越来越慢。
        self.renderer.reset();
        self.renderer.render(|scene| blitz_paint::paint_scene(scene, doc, scale, w, h, 0, 0), &mut self.buffer);
        self.last.paint_us = t.elapsed().as_micros();
        &self.buffer
    }

    pub fn save_png(&mut self, path: &std::path::Path) {
        let (w, h) = (self.width, self.height);
        let mut rgba = self.render().to_vec();
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::save_buffer(path, &rgba, w, h, image::ColorType::Rgba8).unwrap();
    }

    /// 编辑区内容（发信 / 存草稿用的 HTML）。
    pub fn html(&self) -> String {
        self.editor.doc.to_html()
    }

    // ---- 几何 ----

    fn block_of(&self, mut id: NodeId) -> Option<usize> {
        let name = LocalName::from("data-b");
        loop {
            let node = self.base().get_node(id)?;
            if let Some(b) = node.attr(name.clone()) {
                return b.parse().ok();
            }
            if id == self.composer {
                return None;
            }
            id = node.parent?;
        }
    }

    fn is_inside(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match self.base().get_node(id).and_then(|n| n.parent) {
                Some(p) => id = p,
                None => return false,
            }
        }
    }

    fn block_nodes(&self) -> Vec<(usize, NodeId)> {
        let ids = self.base().query_selector_all("#ld-composer [data-b]").unwrap();
        ids.into_iter().filter_map(|id| self.block_of(id).map(|b| (b, id))).collect()
    }

    /// 元素内容框在页面上的位置（CSS 像素）。
    fn content_rect(&self, id: NodeId) -> Rect {
        let node = self.base().get_node(id).unwrap();
        let p = node.absolute_position(0.0, 0.0);
        let l = node.final_layout();
        Rect {
            x: p.x + l.padding.left + l.border.left,
            y: p.y + l.padding.top + l.border.top,
            w: l.content_box_width(),
            h: l.content_box_height(),
        }
    }

    /// 编辑区（含内边距）的位置。
    pub fn composer_rect(&self) -> Rect {
        let node = self.base().get_node(self.composer).unwrap();
        let p = node.absolute_position(0.0, 0.0);
        let l = node.final_layout();
        Rect { x: p.x, y: p.y, w: l.size.width, h: l.size.height }
    }

    /// 工具栏按钮的位置（CSS 像素）。
    pub fn tool_rect(&self, cmd: &str) -> Option<Rect> {
        let (id, _) = self.tools.iter().find(|(_, c)| c == cmd)?;
        let node = self.base().get_node(*id)?;
        let p = node.absolute_position(0.0, 0.0);
        let l = node.final_layout();
        Some(Rect { x: p.x, y: p.y, w: l.size.width, h: l.size.height })
    }

    /// 光标在页面上的位置（CSS 像素）；有选区时为 `None`。
    pub fn caret_rect(&self) -> Option<Rect> {
        // 注意：set_inner_html 插入的节点不进 Blitz 的 id 索引（get_element_by_id 找不到），改用选择器遍历。
        let id = self.base().query_selector("#ld-caret").ok()??;
        let node = self.base().get_node(id)?;
        let p = node.absolute_position(0.0, 0.0);
        let l = node.final_layout();
        Some(Rect { x: p.x, y: p.y, w: l.size.width.max(1.0), h: l.size.height })
    }

    fn view_text_len(&self, block: usize) -> usize {
        let view = self.editor.view();
        view.doc.blocks.get(block).map_or(0, |b| b.text().len())
    }

    /// 把 Blitz 排版文字里的偏移换回模型位置。
    fn to_model(&self, block: usize, offset: usize) -> Pos {
        // 光标 span 是 inline-block，Blitz 在排版文字里用一个 U+FFFC（3 字节）占位，其后的偏移要减掉。
        const OBJ: usize = '\u{FFFC}'.len_utf8();
        let caret = self.editor.view().caret.filter(|c| c.block == block).map(|c| c.offset);
        let offset = match caret {
            Some(c) if offset > c => offset.saturating_sub(OBJ).max(c),
            _ => offset,
        };
        // 空块里的零宽空格不对应模型文字。
        let offset = offset.min(self.view_text_len(block));
        let offset = self.editor.view_offset_to_model(block, offset);
        Pos { block, offset }
    }

    /// 在指定块里按坐标找偏移（坐标超出块时夹到块内）。
    fn offset_in_block(&self, block: usize, id: NodeId, x: f32, y: f32) -> Pos {
        if matches!(self.editor.doc.blocks.get(block).map(|b| &b.kind), Some(BlockKind::Image { .. })) {
            return Pos { block, offset: 0 };
        }
        let r = self.content_rect(id);
        let node = self.base().get_node(id).unwrap();
        let ly = (y - r.y).clamp(1.0, (r.h - 1.0).max(1.0));
        let lx = (x - r.x).clamp(0.0, r.w);
        match node.text_offset_at_point(lx, ly) {
            Some(o) => self.to_model(block, o),
            None => Pos { block, offset: 0 },
        }
    }

    /// 页面坐标（CSS 像素）对应的模型位置。点在文字上用 Blitz 的命中结果；
    /// 点在块之间的空白、行尾右侧等处，就近选块再在块内找偏移。
    pub fn hit_pos(&self, x: f32, y: f32) -> Option<Pos> {
        if let Some((root, off)) = self.base().find_text_position(x, y)
            && let Some(b) = self.block_of(root)
        {
            return Some(self.to_model(b, off));
        }
        let blocks = self.block_nodes();
        let (b, id) = blocks.iter().min_by(|a, b| {
            let d = |id: NodeId| {
                let r = self.content_rect(id);
                if y < r.y { r.y - y } else if y > r.y + r.h { y - r.y - r.h } else { 0.0 }
            };
            d(a.1).total_cmp(&d(b.1))
        })?;
        Some(self.offset_in_block(*b, *id, x, y))
    }

    fn block_node(&self, block: usize) -> Option<NodeId> {
        self.block_nodes().into_iter().find(|(b, _)| *b == block).map(|(_, id)| id)
    }

    /// 当前焦点位置的光标矩形；有选区时先临时折叠再测量。
    fn focus_rect(&mut self) -> Option<Rect> {
        if !self.editor.has_selection() {
            return self.caret_rect();
        }
        let (anchor, focus) = (self.editor.anchor, self.editor.focus);
        self.editor.set_caret(focus, false);
        self.refresh();
        let r = self.caret_rect();
        self.editor.anchor = anchor;
        self.editor.focus = focus;
        r
    }

    fn vertical(&mut self, down: bool, extend: bool) {
        let Some(r) = self.focus_rect() else { return };
        let x = *self.sticky_x.get_or_insert(r.x);
        // 光标高 1.1em，行高 1.6em：按行高跨到上一行 / 下一行的中线。
        let line = r.h / 1.1 * 1.6;
        let mid = r.y + r.h / 2.0;
        let y = if down { mid + line } else { mid - line };
        let cur = self.editor.focus;
        let target = self.hit_pos(x, y).unwrap_or(cur);
        let target = if target == cur || (down && (target.block, target.offset) < (cur.block, cur.offset)) || (!down && (target.block, target.offset) > (cur.block, cur.offset)) {
            // 已在第一行 / 最后一行：移到开头 / 结尾。
            if down {
                let last = self.editor.doc.blocks.len() - 1;
                Pos { block: last, offset: self.editor.doc.blocks[last].text().len() }
            } else {
                Pos { block: 0, offset: 0 }
            }
        } else {
            target
        };
        let sticky = self.sticky_x;
        self.editor.set_caret(target, extend);
        self.sticky_x = sticky;
    }

    /// Home / End：移到当前视觉行的行首 / 行尾。
    fn line_edge(&mut self, end: bool, extend: bool) {
        let block = self.editor.focus.block;
        let (Some(r), Some(id)) = (self.focus_rect(), self.block_node(block)) else {
            return self.editor.move_block_edge(end, extend);
        };
        let c = self.content_rect(id);
        let x = if end { c.x + c.w + 100.0 } else { c.x - 100.0 };
        let p = self.offset_in_block(block, id, x, r.y + r.h / 2.0);
        self.editor.set_caret(p, extend);
    }

    // ---- 输入 ----

    fn command(&mut self, cmd: &str) {
        match cmd {
            "bold" => self.editor.toggle_mark(Mark::Bold),
            "italic" => self.editor.toggle_mark(Mark::Italic),
            "underline" => self.editor.toggle_mark(Mark::Underline),
            "bullet" => self.editor.toggle_block(ListKind::Bullet),
            "numbered" => self.editor.toggle_block(ListKind::Numbered),
            "link" => {
                let has = self.editor.current_style().link.is_some();
                self.editor.set_link(if has { None } else { Some("https://example.com/") });
            }
            "clear" => {
                for m in [Mark::Bold, Mark::Italic, Mark::Underline] {
                    let st = self.editor.current_style();
                    let on = match m {
                        Mark::Bold => st.bold,
                        Mark::Italic => st.italic,
                        Mark::Underline => st.underline,
                    };
                    if on {
                        self.editor.toggle_mark(m);
                    }
                }
                self.editor.set_link(None);
            }
            _ => {}
        }
    }

    fn tool_at(&self, x: f32, y: f32) -> Option<String> {
        let mut id = self.base().element_from_point(x, y)?;
        loop {
            let node = self.base().get_node(id)?;
            if let Some(c) = node.attr(LocalName::from("data-cmd")) {
                return Some(c.to_owned());
            }
            id = node.parent?;
        }
    }

    /// 鼠标是否在编辑区上（窗口程序据此显示 I 形光标）。
    pub fn over_text(&self, x: f32, y: f32) -> bool {
        self.base().element_from_point(x, y).is_some_and(|id| self.is_inside(id, self.composer))
    }

    /// 处理一个输入；返回是否需要重绘。
    pub fn handle(&mut self, input: Input) -> bool {
        let t = Instant::now();
        let e = &mut self.editor;
        let mut keep_sticky = false;
        match input {
            Input::Text(s) => {
                let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n').collect();
                if s.is_empty() || e.preedit.is_some() {
                    return false;
                }
                e.insert_text(&s);
            }
            Input::Preedit(s, cursor) => e.set_preedit(&s, cursor),
            Input::Commit(s) => e.commit(&s),
            Input::Key(k, m) => match k {
                Key::Left => e.move_left(m.shift, m.ctrl),
                Key::Right => e.move_right(m.shift, m.ctrl),
                Key::Up | Key::Down => {
                    self.vertical(k == Key::Down, m.shift);
                    keep_sticky = true;
                }
                Key::Home | Key::End if m.ctrl => {
                    let p = if k == Key::Home {
                        Pos { block: 0, offset: 0 }
                    } else {
                        let last = e.doc.blocks.len() - 1;
                        Pos { block: last, offset: e.doc.blocks[last].text().len() }
                    };
                    e.set_caret(p, m.shift);
                }
                Key::Home | Key::End => self.line_edge(k == Key::End, m.shift),
                Key::Backspace => e.backspace(m.ctrl),
                Key::Delete => e.delete_forward(m.ctrl),
                Key::Enter => e.enter(),
                Key::Escape => return false,
                Key::Char(c) if m.ctrl => match c {
                    'b' => e.toggle_mark(Mark::Bold),
                    'i' => e.toggle_mark(Mark::Italic),
                    'u' => e.toggle_mark(Mark::Underline),
                    'z' if m.shift => e.redo(),
                    'z' => e.undo(),
                    'y' => e.redo(),
                    'a' => e.select_all(),
                    'c' | 'x' => {
                        self.clipboard = e.selected_text();
                        if c == 'x' {
                            e.delete_selection();
                        }
                    }
                    'v' => {
                        let text = self.clipboard.clone();
                        self.editor.insert_text(&text);
                    }
                    _ => return false,
                },
                Key::Char(_) => return false,
            },
            Input::MouseDown { x, y, shift, clicks } => {
                if let Some(cmd) = self.tool_at(x, y) {
                    self.command(&cmd);
                } else if let Some(p) = self.hit_pos(x, y) {
                    if self.editor.preedit.is_some() {
                        // 组字中点击：按浏览器的做法先确认候选文字。
                        let (text, _) = self.editor.preedit.clone().unwrap();
                        self.editor.commit(&text);
                    }
                    if clicks >= 3 {
                        let len = self.editor.doc.blocks[p.block].text().len();
                        self.editor.set_caret(Pos { block: p.block, offset: 0 }, false);
                        self.editor.set_caret(Pos { block: p.block, offset: len }, true);
                    } else if clicks == 2 {
                        self.editor.select_word(p);
                    } else {
                        self.editor.set_caret(p, shift);
                        self.dragging = true;
                    }
                } else {
                    return false;
                }
            }
            Input::MouseMove { x, y } => {
                if !self.dragging {
                    return false;
                }
                match self.hit_pos(x, y) {
                    Some(p) if p != self.editor.focus => self.editor.set_caret(p, true),
                    _ => return false,
                }
            }
            Input::MouseUp => {
                self.dragging = false;
                return false;
            }
        }
        if !keep_sticky {
            self.sticky_x = None;
        }
        self.pending_model_us = t.elapsed().as_micros();
        self.refresh();
        true
    }

    /// 调试用：文档中的节点数（检查替换子节点后旧节点是否释放）。
    pub fn node_count(&self) -> usize {
        self.base().tree().len()
    }

    /// 调试用：编辑区内每个块在 Blitz 排版结果里的文字，用于核对与模型逐字节一致。
    pub fn layout_texts(&self) -> Vec<(usize, String)> {
        self.block_nodes()
            .into_iter()
            .filter_map(|(b, id)| {
                let node = self.base().get_node(id)?;
                let text = node.element_data()?.inline_layout_data.as_ref()?.text.clone();
                Some((b, text))
            })
            .collect()
    }
}
