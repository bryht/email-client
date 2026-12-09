//! 编辑器状态与编辑操作：输入、删除、分段、合并、光标移动、选区、格式、列表、撤销。
//!
//! 浏览器的 contenteditable 自带这些行为；换成纯 Rust 渲染后要由应用自己实现。
//! 这里只依赖文档模型，不依赖任何渲染器：渲染器负责把坐标换成 [`Pos`]（点击、上下移动），
//! 再调用这里的方法。

use crate::{Block, BlockKind, Doc, Pos, Run, Style, View, split_runs};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ListKind {
    Bullet,
    Numbered,
    Quote,
}

#[derive(Clone, Debug)]
struct Snapshot {
    doc: Doc,
    anchor: Pos,
    focus: Pos,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

#[derive(Clone, Debug)]
pub struct Editor {
    pub doc: Doc,
    pub anchor: Pos,
    pub focus: Pos,
    /// 输入法尚未确认的文字及其光标（字节偏移，相对预编辑文字）。
    pub preedit: Option<(String, usize)>,
    /// 光标折叠时按下 Ctrl+B 等，记下接下来输入文字的格式。
    pending: Option<Style>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Option<EditKind>,
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(j, _)| j)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 合并相邻同格式的文字段，删掉空段。
fn normalize(runs: Vec<Run>) -> Vec<Run> {
    let mut out: Vec<Run> = vec![];
    for r in runs {
        if r.text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.style == r.style => last.text += &r.text,
            _ => out.push(r),
        }
    }
    out
}

fn style_at(runs: &[Run], offset: usize) -> Style {
    // 与浏览器一致：新输入的文字继承光标左侧文字的格式；在块首则继承右侧。
    let mut pos = 0;
    let mut found = None;
    for r in runs {
        let end = pos + r.text.len();
        if offset > pos && offset <= end {
            found = Some(r.style.clone());
            break;
        }
        pos = end;
    }
    let mut s = found
        .or_else(|| runs.first().map(|r| r.style.clone()))
        .unwrap_or_default();
    s.selected = false;
    s.preedit = false;
    s
}

impl Editor {
    pub fn new(doc: Doc) -> Self {
        let mut doc = doc;
        if doc.blocks.is_empty() {
            doc.blocks.push(Block {
                kind: BlockKind::Paragraph,
                runs: vec![],
            });
        }
        let p = Pos {
            block: 0,
            offset: 0,
        };
        Editor {
            doc,
            anchor: p,
            focus: p,
            preedit: None,
            pending: None,
            undo: vec![],
            redo: vec![],
            last_edit: None,
        }
    }

    pub fn caret(&self) -> Pos {
        self.focus
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.focus
    }

    /// 选区的起点和终点（按文档顺序）。
    pub fn range(&self) -> (Pos, Pos) {
        let (a, f) = (self.anchor, self.focus);
        if (a.block, a.offset) <= (f.block, f.offset) {
            (a, f)
        } else {
            (f, a)
        }
    }

    fn block_len(&self, b: usize) -> usize {
        self.doc.blocks[b].runs.iter().map(|r| r.text.len()).sum()
    }

    fn clamp(&self, p: Pos) -> Pos {
        let block = p.block.min(self.doc.blocks.len() - 1);
        let text = self.doc.blocks[block].text();
        let mut offset = p.offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        Pos { block, offset }
    }

    fn snapshot(&mut self, kind: EditKind) {
        // 连续输入（或连续删除）合并为一步撤销，与浏览器相近。
        if kind != EditKind::Other && self.last_edit == Some(kind) {
            return;
        }
        self.undo.push(Snapshot {
            doc: self.doc.clone(),
            anchor: self.anchor,
            focus: self.focus,
        });
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.last_edit = Some(kind);
    }

    fn break_coalescing(&mut self) {
        self.last_edit = None;
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(Snapshot {
                doc: self.doc.clone(),
                anchor: self.anchor,
                focus: self.focus,
            });
            self.doc = s.doc;
            self.anchor = s.anchor;
            self.focus = s.focus;
        }
        self.last_edit = None;
        self.pending = None;
    }

    pub fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(Snapshot {
                doc: self.doc.clone(),
                anchor: self.anchor,
                focus: self.focus,
            });
            self.doc = s.doc;
            self.anchor = s.anchor;
            self.focus = s.focus;
        }
        self.last_edit = None;
        self.pending = None;
    }

    // ---- 选区与光标 ----

    /// 设置光标；`extend` 为真时保留锚点（Shift+点击、拖动）。
    pub fn set_caret(&mut self, p: Pos, extend: bool) {
        let p = self.clamp(p);
        self.focus = p;
        if !extend {
            self.anchor = p;
        }
        self.pending = None;
        self.break_coalescing();
    }

    pub fn select_all(&mut self) {
        let last = self.doc.blocks.len() - 1;
        self.anchor = Pos {
            block: 0,
            offset: 0,
        };
        self.focus = Pos {
            block: last,
            offset: self.block_len(last),
        };
        self.break_coalescing();
    }

    /// 双击选词。
    pub fn select_word(&mut self, p: Pos) {
        let p = self.clamp(p);
        let text = self.doc.blocks[p.block].text();
        let mut start = p.offset;
        while start > 0 {
            let q = prev_boundary(&text, start);
            if !text[q..start].chars().all(is_word) {
                break;
            }
            start = q;
        }
        let mut end = p.offset;
        while end < text.len() {
            let q = next_boundary(&text, end);
            if !text[end..q].chars().all(is_word) {
                break;
            }
            end = q;
        }
        self.anchor = Pos {
            block: p.block,
            offset: start,
        };
        self.focus = Pos {
            block: p.block,
            offset: end,
        };
        self.break_coalescing();
    }

    pub fn move_left(&mut self, extend: bool, word: bool) {
        if self.has_selection() && !extend {
            let (s, _) = self.range();
            return self.set_caret(s, false);
        }
        let p = self.focus;
        let text = self.doc.blocks[p.block].text();
        let np = if p.offset > 0 {
            let mut o = prev_boundary(&text, p.offset);
            if word {
                while o > 0 && !text[o..].chars().next().is_some_and(is_word) {
                    o = prev_boundary(&text, o);
                }
                while o > 0 && text[..o].chars().next_back().is_some_and(is_word) {
                    o = prev_boundary(&text, o);
                }
            }
            Pos {
                block: p.block,
                offset: o,
            }
        } else if p.block > 0 {
            Pos {
                block: p.block - 1,
                offset: self.block_len(p.block - 1),
            }
        } else {
            p
        };
        self.set_caret(np, extend);
    }

    pub fn move_right(&mut self, extend: bool, word: bool) {
        if self.has_selection() && !extend {
            let (_, e) = self.range();
            return self.set_caret(e, false);
        }
        let p = self.focus;
        let text = self.doc.blocks[p.block].text();
        let np = if p.offset < text.len() {
            let mut o = next_boundary(&text, p.offset);
            if word {
                while o < text.len() && text[o..].chars().next().is_some_and(is_word) {
                    o = next_boundary(&text, o);
                }
                while o < text.len() && !text[o..].chars().next().is_some_and(is_word) {
                    o = next_boundary(&text, o);
                }
            }
            Pos {
                block: p.block,
                offset: o,
            }
        } else if p.block + 1 < self.doc.blocks.len() {
            Pos {
                block: p.block + 1,
                offset: 0,
            }
        } else {
            p
        };
        self.set_caret(np, extend);
    }

    /// Home/End 按块处理；按视觉行的版本由渲染器给出行首行尾位置后调用 `set_caret`。
    pub fn move_block_edge(&mut self, end: bool, extend: bool) {
        let b = self.focus.block;
        let offset = if end { self.block_len(b) } else { 0 };
        self.set_caret(Pos { block: b, offset }, extend);
    }

    // ---- 文字编辑 ----

    /// 删除选区内容，光标落在原选区起点。返回是否删除了内容。
    fn delete_selection_inner(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (s, e) = self.range();
        if s.block == e.block {
            let b = &mut self.doc.blocks[s.block];
            let (left, rest) = split_runs(&b.runs, s.offset);
            let (_, right) = split_runs(&rest, e.offset - s.offset);
            b.runs = normalize([left, right].concat());
        } else {
            let (left, _) = split_runs(&self.doc.blocks[s.block].runs, s.offset);
            let (_, right) = split_runs(&self.doc.blocks[e.block].runs, e.offset);
            // 跨块删除：保留起点块的类型，终点块剩余文字接到后面，中间的块全部删掉。
            let start_is_image = matches!(self.doc.blocks[s.block].kind, BlockKind::Image { .. });
            self.doc.blocks[s.block].runs = normalize([left, right].concat());
            if start_is_image {
                self.doc.blocks[s.block].kind = BlockKind::Paragraph;
            }
            self.doc.blocks.drain(s.block + 1..=e.block);
        }
        self.anchor = s;
        self.focus = s;
        self.renumber();
        true
    }

    pub fn delete_selection(&mut self) {
        if self.has_selection() {
            self.snapshot(EditKind::Other);
            self.delete_selection_inner();
            self.break_coalescing();
        }
    }

    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.snapshot(if text.chars().any(|c| c.is_whitespace()) {
            EditKind::Other
        } else {
            EditKind::Typing
        });
        self.delete_selection_inner();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.split_block_inner();
            }
            let line = line.replace('\r', "").replace('\t', "    ");
            if line.is_empty() {
                continue;
            }
            let p = self.focus;
            if matches!(self.doc.blocks[p.block].kind, BlockKind::Image { .. }) {
                // 在图片块上输入：在其后新建一段。
                self.doc.blocks.insert(
                    p.block + 1,
                    Block {
                        kind: BlockKind::Paragraph,
                        runs: vec![],
                    },
                );
                self.focus = Pos {
                    block: p.block + 1,
                    offset: 0,
                };
            }
            let p = self.focus;
            let b = &mut self.doc.blocks[p.block];
            let style = self
                .pending
                .clone()
                .unwrap_or_else(|| style_at(&b.runs, p.offset));
            let (left, right) = split_runs(&b.runs, p.offset);
            b.runs = normalize(
                [
                    left,
                    vec![Run {
                        text: line.clone(),
                        style,
                    }],
                    right,
                ]
                .concat(),
            );
            self.focus = Pos {
                block: p.block,
                offset: p.offset + line.len(),
            };
        }
        self.anchor = self.focus;
        if text.contains(char::is_whitespace) {
            self.break_coalescing();
        }
    }

    /// 插入已经清洗并解析的富文本片段。单段文字接入当前段，其他块保留自己的类型。
    pub fn insert_fragment(&mut self, mut fragment: Doc) {
        if fragment.blocks.is_empty() {
            return;
        }
        self.snapshot(EditKind::Other);
        self.delete_selection_inner();
        let at = self.focus;
        let block = &mut self.doc.blocks[at.block];
        let (left, right) = split_runs(&block.runs, at.offset);
        if fragment.blocks.len() == 1
            && matches!(
                fragment.blocks[0].kind,
                BlockKind::Paragraph | BlockKind::Div
            )
            && !matches!(block.kind, BlockKind::Image { .. })
        {
            let pasted = fragment.blocks.pop().unwrap().runs;
            self.focus.offset += pasted.iter().map(|run| run.text.len()).sum::<usize>();
            block.runs = normalize([left, pasted, right].concat());
        } else {
            let kind = block.kind.clone();
            let keep_prefix = !left.is_empty() || matches!(kind, BlockKind::Image { .. });
            let mut inserted = Vec::new();
            if keep_prefix {
                inserted.push(Block {
                    kind: kind.clone(),
                    runs: left,
                });
            }
            inserted.append(&mut fragment.blocks);
            let last = inserted.last().unwrap();
            let offset = last.runs.iter().map(|run| run.text.len()).sum();
            let block = at.block + inserted.len() - 1;
            let after_image = matches!(last.kind, BlockKind::Image { .. });
            if !right.is_empty() || after_image {
                let kind = if matches!(kind, BlockKind::Image { .. }) {
                    BlockKind::Paragraph
                } else {
                    kind
                };
                inserted.push(Block { kind, runs: right });
            }
            self.doc.blocks.splice(at.block..=at.block, inserted);
            self.focus = if after_image {
                Pos {
                    block: block + 1,
                    offset: 0,
                }
            } else {
                Pos { block, offset }
            };
        }
        self.anchor = self.focus;
        self.pending = None;
        self.renumber();
        self.break_coalescing();
    }

    fn split_block_inner(&mut self) {
        let p = self.focus;
        let kind = self.doc.blocks[p.block].kind.clone();
        let empty = self.block_len(p.block) == 0;
        // 空的列表项或引用按回车：退出列表 / 引用。与 Chromium 的 contenteditable 一致：
        // 退出列表变成 <div>（没有段距），退出引用变成段落。
        if empty
            && matches!(
                kind,
                BlockKind::Bullet | BlockKind::Numbered(_) | BlockKind::Quote
            )
        {
            self.doc.blocks[p.block].kind = if kind == BlockKind::Quote {
                BlockKind::Paragraph
            } else {
                BlockKind::Div
            };
            self.renumber();
            return;
        }
        if let BlockKind::Image { .. } = kind {
            self.doc.blocks.insert(
                p.block + 1,
                Block {
                    kind: BlockKind::Paragraph,
                    runs: vec![],
                },
            );
            self.focus = Pos {
                block: p.block + 1,
                offset: 0,
            };
            self.anchor = self.focus;
            return;
        }
        let (left, right) = split_runs(&self.doc.blocks[p.block].runs, p.offset);
        // 新块保留光标处的格式（空块里下一次输入沿用）。
        let mut carry = style_at(&self.doc.blocks[p.block].runs, p.offset);
        carry.link = None;
        self.doc.blocks[p.block].runs = normalize(left);
        let new_kind = match kind {
            BlockKind::Signature => BlockKind::Paragraph,
            k => k,
        };
        self.doc.blocks.insert(
            p.block + 1,
            Block {
                kind: new_kind,
                runs: normalize(right),
            },
        );
        self.focus = Pos {
            block: p.block + 1,
            offset: 0,
        };
        self.anchor = self.focus;
        if self.block_len(p.block + 1) == 0 && carry != Style::default() {
            self.pending = Some(carry);
        }
        self.renumber();
    }

    pub fn enter(&mut self) {
        self.snapshot(EditKind::Other);
        self.delete_selection_inner();
        let pending = self.pending.clone();
        self.split_block_inner();
        // 用户刚切换过格式（如关掉粗体）时以用户的选择为准，否则沿用光标处的格式。
        if let Some(mut pending) = pending {
            pending.link = None;
            self.pending = Some(pending);
        }
        self.break_coalescing();
    }

    pub fn backspace(&mut self, word: bool) {
        if self.has_selection() {
            return self.delete_selection();
        }
        let p = self.focus;
        if p.offset > 0 {
            self.snapshot(EditKind::Deleting);
            self.anchor = p;
            self.move_left(true, word);
            self.delete_selection_inner();
            self.last_edit = Some(EditKind::Deleting);
            return;
        }
        let kind = self.doc.blocks[p.block].kind.clone();
        self.snapshot(EditKind::Other);
        match kind {
            // 块首退格：列表项 / 引用先变回普通段落，再按一次才和上一块合并（与浏览器一致）。
            BlockKind::Bullet | BlockKind::Numbered(_) | BlockKind::Quote => {
                self.doc.blocks[p.block].kind = BlockKind::Paragraph;
                self.renumber();
            }
            BlockKind::Image { .. } => {
                self.doc.blocks.remove(p.block);
                if self.doc.blocks.is_empty() {
                    self.doc.blocks.push(Block {
                        kind: BlockKind::Paragraph,
                        runs: vec![],
                    });
                }
                let b = p.block.saturating_sub(1);
                let np = if p.block > 0 {
                    Pos {
                        block: b,
                        offset: self.block_len(b),
                    }
                } else {
                    Pos {
                        block: 0,
                        offset: 0,
                    }
                };
                self.anchor = np;
                self.focus = np;
            }
            _ if p.block > 0 => self.merge_with_previous(p.block),
            _ => {}
        }
        self.break_coalescing();
    }

    pub fn delete_forward(&mut self, word: bool) {
        if self.has_selection() {
            return self.delete_selection();
        }
        let p = self.focus;
        if p.offset < self.block_len(p.block) {
            self.snapshot(EditKind::Deleting);
            self.anchor = p;
            self.move_right(true, word);
            self.anchor = p;
            self.delete_selection_inner();
            self.last_edit = Some(EditKind::Deleting);
        } else if p.block + 1 < self.doc.blocks.len() {
            self.snapshot(EditKind::Other);
            if matches!(self.doc.blocks[p.block + 1].kind, BlockKind::Image { .. }) {
                self.doc.blocks.remove(p.block + 1);
            } else {
                self.merge_with_previous(p.block + 1);
                self.focus = p;
                self.anchor = p;
            }
            self.break_coalescing();
        }
    }

    fn merge_with_previous(&mut self, b: usize) {
        let prev = b - 1;
        if matches!(self.doc.blocks[prev].kind, BlockKind::Image { .. }) {
            // 上一块是图片：退格删除图片。
            self.doc.blocks.remove(prev);
            let np = Pos {
                block: prev,
                offset: 0,
            };
            self.anchor = np;
            self.focus = np;
            return;
        }
        let at = self.block_len(prev);
        let moved = self.doc.blocks.remove(b).runs;
        let runs = std::mem::take(&mut self.doc.blocks[prev].runs);
        self.doc.blocks[prev].runs = normalize([runs, moved].concat());
        let np = Pos {
            block: prev,
            offset: at,
        };
        self.anchor = np;
        self.focus = np;
        self.renumber();
    }

    // ---- 预编辑（输入法） ----

    /// 输入法开始或更新组字：先删掉选区（与浏览器相同），再显示候选文字。
    pub fn set_preedit(&mut self, text: &str, cursor: Option<usize>) {
        if text.is_empty() {
            self.preedit = None;
            return;
        }
        if self.preedit.is_none() && self.has_selection() {
            self.delete_selection();
        }
        self.preedit = Some((
            text.to_owned(),
            cursor.unwrap_or(text.len()).min(text.len()),
        ));
    }

    pub fn commit(&mut self, text: &str) {
        self.preedit = None;
        self.insert_text(text);
        // 每次上屏单独成一步撤销。
        self.break_coalescing();
    }

    // ---- 格式 ----

    /// 当前光标 / 选区起点的格式，用于工具栏按钮的按下状态。
    pub fn current_style(&self) -> Style {
        if let Some(p) = &self.pending {
            return p.clone();
        }
        let (s, e) = self.range();
        if s != e {
            // 选区：只有全部文字都带某个格式时才算“开”。
            let mut all = Style {
                bold: true,
                italic: true,
                underline: true,
                ..Default::default()
            };
            let mut any = false;
            self.for_each_selected_run(|r| {
                any = true;
                all.bold &= r.style.bold;
                all.italic &= r.style.italic;
                all.underline &= r.style.underline;
            });
            return if any { all } else { Style::default() };
        }
        style_at(&self.doc.blocks[s.block].runs, s.offset)
    }

    fn for_each_selected_run(&self, mut f: impl FnMut(&Run)) {
        let (s, e) = self.range();
        for bi in s.block..=e.block {
            let runs = &self.doc.blocks[bi].runs;
            let from = if bi == s.block { s.offset } else { 0 };
            let to = if bi == e.block {
                e.offset
            } else {
                self.block_len(bi)
            };
            let (_, rest) = split_runs(runs, from);
            let (mid, _) = split_runs(&rest, to - from);
            mid.iter().filter(|r| !r.text.is_empty()).for_each(&mut f);
        }
    }

    pub fn toggle_mark(&mut self, mark: Mark) {
        let get = |s: &Style| match mark {
            Mark::Bold => s.bold,
            Mark::Italic => s.italic,
            Mark::Underline => s.underline,
        };
        let set = |s: &mut Style, v: bool| match mark {
            Mark::Bold => s.bold = v,
            Mark::Italic => s.italic = v,
            Mark::Underline => s.underline = v,
        };
        let on = !get(&self.current_style());
        if !self.has_selection() {
            let mut st = self.current_style();
            set(&mut st, on);
            self.pending = Some(st);
            return;
        }
        self.snapshot(EditKind::Other);
        let (s, e) = self.range();
        for bi in s.block..=e.block {
            let len = self.block_len(bi);
            let from = if bi == s.block { s.offset } else { 0 };
            let to = if bi == e.block { e.offset } else { len };
            let b = &mut self.doc.blocks[bi];
            let (left, rest) = split_runs(&b.runs, from);
            let (mut mid, right) = split_runs(&rest, to - from);
            for r in &mut mid {
                set(&mut r.style, on);
            }
            b.runs = normalize([left, mid, right].concat());
        }
        self.break_coalescing();
    }

    /// 工具栏的列表 / 引用按钮：所选块已经是该类型则变回段落，否则全部改成该类型。
    pub fn toggle_block(&mut self, kind: ListKind) {
        self.snapshot(EditKind::Other);
        let (s, e) = self.range();
        let is = |k: &BlockKind| match kind {
            ListKind::Bullet => matches!(k, BlockKind::Bullet),
            ListKind::Numbered => matches!(k, BlockKind::Numbered(_)),
            ListKind::Quote => matches!(k, BlockKind::Quote),
        };
        let all = (s.block..=e.block).all(|b| is(&self.doc.blocks[b].kind));
        for block in &mut self.doc.blocks[s.block..=e.block] {
            let k = &mut block.kind;
            if matches!(k, BlockKind::Image { .. }) {
                continue;
            }
            *k = if all {
                BlockKind::Paragraph
            } else {
                match kind {
                    ListKind::Bullet => BlockKind::Bullet,
                    ListKind::Numbered => BlockKind::Numbered(0),
                    ListKind::Quote => BlockKind::Quote,
                }
            };
        }
        self.renumber();
        self.break_coalescing();
    }

    pub fn set_link(&mut self, href: Option<&str>) {
        self.style_selection(|style| style.link = href.map(str::to_owned));
    }

    pub fn clear_formatting(&mut self) {
        if self.has_selection() {
            self.style_selection(|style| *style = Style::default());
        } else {
            self.pending = Some(Style::default());
        }
    }

    fn style_selection(&mut self, apply: impl Fn(&mut Style)) {
        if !self.has_selection() {
            return;
        }
        self.snapshot(EditKind::Other);
        let (s, e) = self.range();
        for bi in s.block..=e.block {
            let len = self.block_len(bi);
            let from = if bi == s.block { s.offset } else { 0 };
            let to = if bi == e.block { e.offset } else { len };
            let b = &mut self.doc.blocks[bi];
            let (left, rest) = split_runs(&b.runs, from);
            let (mut mid, right) = split_runs(&rest, to - from);
            for r in &mut mid {
                apply(&mut r.style);
            }
            b.runs = normalize([left, mid, right].concat());
        }
        self.break_coalescing();
    }

    /// 选中的纯文本（复制用）。
    pub fn selected_text(&self) -> String {
        let (s, e) = self.range();
        let mut out = String::new();
        for (offset, block) in self.doc.blocks[s.block..=e.block].iter().enumerate() {
            let bi = s.block + offset;
            let t = block.text();
            let from = if bi == s.block { s.offset } else { 0 };
            let to = if bi == e.block { e.offset } else { t.len() };
            if bi > s.block {
                out.push('\n');
            }
            out += &t[from..to];
        }
        out
    }

    /// 选区的 HTML，保留文字格式与选中的图片。
    pub fn selected_html(&self) -> Option<String> {
        let (start, end) = self.range();
        if start == end {
            return None;
        }
        let blocks = self.doc.blocks[start.block..=end.block]
            .iter()
            .enumerate()
            .map(|(index, block)| {
                let i = start.block + index;
                let from = if i == start.block { start.offset } else { 0 };
                let to = if i == end.block {
                    end.offset
                } else {
                    self.block_len(i)
                };
                let (_, tail) = split_runs(&block.runs, from);
                let (runs, _) = split_runs(&tail, to - from);
                Block {
                    kind: block.kind.clone(),
                    runs,
                }
            })
            .collect();
        Some(Doc { blocks }.to_html())
    }

    fn renumber(&mut self) {
        let mut n = 0;
        for b in &mut self.doc.blocks {
            match &mut b.kind {
                BlockKind::Numbered(k) => {
                    n += 1;
                    *k = n;
                }
                _ => n = 0,
            }
        }
    }

    /// 要画出来的视图：选区（可跨块）标成 selected，预编辑文字插在光标处；有选区时不画光标。
    pub fn view(&self) -> View {
        let mut doc = self.doc.clone();
        if self.has_selection() {
            let (s, e) = self.range();
            for (offset, block) in doc.blocks[s.block..=e.block].iter_mut().enumerate() {
                let bi = s.block + offset;
                let len: usize = block.runs.iter().map(|r| r.text.len()).sum();
                let from = if bi == s.block { s.offset } else { 0 };
                let to = if bi == e.block { e.offset } else { len };
                block.runs = crate::mark_range(&block.runs, from, to);
            }
            return View { doc, caret: None };
        }
        let p = self.focus;
        if let Some((text, cursor)) = &self.preedit {
            let b = &mut doc.blocks[p.block];
            b.runs = crate::insert_preedit(&b.runs, p.offset, text);
            return View {
                doc,
                caret: Some(Pos {
                    block: p.block,
                    offset: p.offset + cursor,
                }),
            };
        }
        View {
            doc,
            caret: Some(p),
        }
    }

    /// 把渲染出的块内偏移（含预编辑文字）换回模型偏移。
    pub fn view_offset_to_model(&self, block: usize, offset: usize) -> usize {
        match &self.preedit {
            Some((text, _))
                if block == self.focus.block
                    && !self.has_selection()
                    && offset > self.focus.offset =>
            {
                offset.saturating_sub(text.len()).max(self.focus.offset)
            }
            _ => offset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(html: &str) -> Editor {
        Editor::new(Doc::parse_html(html))
    }

    #[test]
    fn typing_inherits_style_and_undo_coalesces() {
        let mut e = ed("<p>Hi <b>Maya</b></p>");
        e.set_caret(
            Pos {
                block: 0,
                offset: 7,
            },
            false,
        );
        e.insert_text("!");
        e.insert_text("!");
        assert_eq!(e.doc.to_html(), "<p>Hi <b>Maya!!</b></p>");
        e.undo();
        assert_eq!(e.doc.to_html(), "<p>Hi <b>Maya</b></p>");
        e.redo();
        assert_eq!(e.doc.to_html(), "<p>Hi <b>Maya!!</b></p>");
    }

    #[test]
    fn enter_splits_and_backspace_merges() {
        let mut e = ed("<p>Hello world</p>");
        e.set_caret(
            Pos {
                block: 0,
                offset: 5,
            },
            false,
        );
        e.enter();
        assert_eq!(e.doc.to_html(), "<p>Hello</p><p> world</p>");
        assert_eq!(
            e.caret(),
            Pos {
                block: 1,
                offset: 0
            }
        );
        e.backspace(false);
        assert_eq!(e.doc.to_html(), "<p>Hello world</p>");
        assert_eq!(
            e.caret(),
            Pos {
                block: 0,
                offset: 5
            }
        );
    }

    #[test]
    fn list_enter_twice_exits_list() {
        let mut e = ed("<ul><li>one</li></ul>");
        e.move_block_edge(true, false);
        e.enter();
        e.insert_text("two");
        e.enter();
        e.enter();
        e.insert_text("after");
        assert_eq!(
            e.doc.to_html(),
            "<ul><li>one</li><li>two</li></ul><div>after</div>"
        );
        // 在 div 里回车继续生成 div；div 能原样解析回来
        e.enter();
        e.insert_text("more");
        let html = e.doc.to_html();
        assert_eq!(
            html,
            "<ul><li>one</li><li>two</li></ul><div>after</div><div>more</div>"
        );
        assert_eq!(Doc::parse_html(&html).to_html(), html);
    }

    #[test]
    fn backspace_at_list_start_outdents_first() {
        let mut e = ed("<p>a</p><ol><li>b</li><li>c</li></ol>");
        e.set_caret(
            Pos {
                block: 1,
                offset: 0,
            },
            false,
        );
        e.backspace(false);
        assert_eq!(e.doc.blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(e.doc.blocks[2].kind, BlockKind::Numbered(1));
        e.backspace(false);
        assert_eq!(e.doc.to_html(), "<p>ab</p><ol><li>c</li></ol>");
    }

    #[test]
    fn bold_across_blocks_and_toggle_off() {
        let mut e = ed("<p>abc</p><p>def</p>");
        e.set_caret(
            Pos {
                block: 0,
                offset: 1,
            },
            false,
        );
        e.set_caret(
            Pos {
                block: 1,
                offset: 2,
            },
            true,
        );
        e.toggle_mark(Mark::Bold);
        assert_eq!(e.doc.to_html(), "<p>a<b>bc</b></p><p><b>de</b>f</p>");
        e.toggle_mark(Mark::Bold);
        assert_eq!(e.doc.to_html(), "<p>abc</p><p>def</p>");
    }

    #[test]
    fn collapsed_bold_applies_to_next_typing() {
        let mut e = ed("<p>ab</p>");
        e.move_block_edge(true, false);
        e.toggle_mark(Mark::Bold);
        e.insert_text("CD");
        e.toggle_mark(Mark::Bold);
        e.insert_text("e");
        assert_eq!(e.doc.to_html(), "<p>ab<b>CD</b>e</p>");
    }

    #[test]
    fn bold_off_then_enter_stays_off() {
        let mut e = ed("<p>a</p>");
        e.move_block_edge(true, false);
        e.toggle_mark(Mark::Bold);
        e.insert_text("B");
        e.toggle_mark(Mark::Bold);
        e.enter();
        e.insert_text("c");
        assert_eq!(e.doc.to_html(), "<p>a<b>B</b></p><p>c</p>");
        // 粗体文字末尾直接回车：新行继续粗体（与浏览器一致）
        let mut e = ed("<p><b>x</b></p>");
        e.move_block_edge(true, false);
        e.enter();
        e.insert_text("y");
        assert_eq!(e.doc.to_html(), "<p><b>x</b></p><p><b>y</b></p>");
    }

    #[test]
    fn delete_selection_across_blocks() {
        let mut e = ed("<p>hello</p><ul><li>x</li></ul><p>world</p>");
        e.set_caret(
            Pos {
                block: 0,
                offset: 2,
            },
            false,
        );
        e.set_caret(
            Pos {
                block: 2,
                offset: 3,
            },
            true,
        );
        e.insert_text("Y");
        assert_eq!(e.doc.to_html(), "<p>heYld</p>");
    }

    #[test]
    fn ime_preedit_then_commit_chinese() {
        let mut e = ed("<p>by Wednesday.</p>");
        e.move_block_edge(true, false);
        e.set_preedit("xia", None);
        e.set_preedit("下周", Some(3));
        let v = e.view();
        assert_eq!(v.doc.blocks[0].text(), "by Wednesday.下周");
        assert_eq!(
            v.caret,
            Some(Pos {
                block: 0,
                offset: "by Wednesday.下".len()
            })
        );
        e.set_preedit("", None);
        e.commit("下周三前回复");
        assert_eq!(e.doc.to_html(), "<p>by Wednesday.下周三前回复</p>");
        // 中文按字符删除，不会删出半个 UTF-8 字符。
        e.backspace(false);
        assert_eq!(e.doc.blocks[0].text(), "by Wednesday.下周三前回");
        e.move_left(false, false);
        e.move_left(true, false);
        assert_eq!(e.selected_text(), "前");
    }

    #[test]
    fn ime_replaces_selection() {
        let mut e = ed("<p>rollout plan</p>");
        e.select_word(Pos {
            block: 0,
            offset: 2,
        });
        assert_eq!(e.selected_text(), "rollout");
        e.set_preedit("计划", None);
        e.commit("计划");
        assert_eq!(e.doc.blocks[0].text(), "计划 plan");
    }

    #[test]
    fn word_movement() {
        let mut e = ed("<p>one two, three</p>");
        e.move_right(false, true);
        assert_eq!(e.caret().offset, 4);
        e.move_right(false, true);
        assert_eq!(e.caret().offset, 9);
        e.move_block_edge(true, false);
        e.backspace(true);
        assert_eq!(e.doc.blocks[0].text(), "one two, ");
    }

    #[test]
    fn image_block_backspace_and_typing() {
        let mut e = ed("<p>a</p><p><img src=\"data:image/png;base64,iVBORw0KGgo=\"></p><p>b</p>");
        assert!(matches!(e.doc.blocks[1].kind, BlockKind::Image { .. }));
        e.set_caret(
            Pos {
                block: 2,
                offset: 0,
            },
            false,
        );
        e.backspace(false);
        assert_eq!(e.doc.to_html(), "<p>a</p><p>b</p>");
    }
}
