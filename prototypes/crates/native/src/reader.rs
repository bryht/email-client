//! 方案 B 的来信显示：不实现 CSS 层叠和表格布局，把 HTML 简化成“阅读模式”的块流
//! （段落、标题、列表、引用、图片、分隔线，简单的数据表格按网格显示，排版用的表格拆成上下排列的块），
//! 只认内联 style 中最常见的文字属性。这是没有 HTML 引擎时原生客户端常见的做法。

use crate::{Ctx, DisplayList, Op, Span, rgb};
use html5ever::tendril::TendrilSink;
use kurbo::Rect;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

const BASE_FONT: &str = "system-ui, -apple-system, 'Segoe UI', sans-serif";

#[derive(Clone)]
struct Ctx2 {
    color: [u8; 4],
    size: f32,
    weight: f32,
    italic: bool,
    underline: bool,
    strike: bool,
    family: String,
    align: f32,
    background: Option<[u8; 4]>,
    link: bool,
}

enum Item {
    Text { spans: Vec<Span>, align: f32, indent: f64, top: f64, bottom: f64, quote: u32, marker: Option<String>, line_height: f32 },
    Image { png: Vec<u8>, width: Option<f64>, align: f32, indent: f64 },
    Rule,
    Grid { rows: Vec<Vec<Vec<Span>>>, border: bool, header: bool },
}

struct Walker {
    items: Vec<Item>,
    spans: Vec<Span>,
    indent: f64,
    quote: u32,
    pending_top: f64,
    marker: Option<String>,
    align: f32,
}

fn parse_color(v: &str) -> Option<[u8; 4]> {
    let v = v.trim().to_ascii_lowercase();
    if let Some(h) = v.strip_prefix('#') {
        let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_string() };
        return u32::from_str_radix(&h[..6.min(h.len())], 16).ok().map(rgb);
    }
    if let Some(inner) = v.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let n: Vec<u8> = inner.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if n.len() == 3 { return Some([n[0], n[1], n[2], 255]); }
    }
    Some(match v.as_str() {
        "red" => rgb(0xff0000), "gray" | "grey" => rgb(0x808080), "white" => rgb(0xffffff),
        "black" | "windowtext" => rgb(0), "blue" => rgb(0x0000ff), "green" => rgb(0x008000),
        _ => return None,
    })
}

/// 阅读模式不画背景色，原本放在深色背景上的浅色文字改用正文颜色，免得看不见。
fn readable(c: [u8; 4]) -> [u8; 4] {
    let l = 0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32;
    if l > 200.0 { rgb(0x1f2328) } else { c }
}

fn parse_len(v: &str, base: f32) -> Option<f32> {
    let v = v.trim();
    if let Some(n) = v.strip_suffix("px") { return n.trim().parse().ok(); }
    if let Some(n) = v.strip_suffix("pt") { return n.trim().parse::<f32>().ok().map(|x| x * 4.0 / 3.0); }
    if let Some(n) = v.strip_suffix("em") { return n.trim().parse::<f32>().ok().map(|x| x * base); }
    if let Some(n) = v.strip_suffix('%') { return n.trim().parse::<f32>().ok().map(|x| x * base / 100.0); }
    None
}

fn attr(n: &Handle, name: &str) -> Option<String> {
    if let NodeData::Element { attrs, .. } = &n.data {
        attrs.borrow().iter().find(|a| &*a.name.local == name).map(|a| a.value.to_string())
    } else {
        None
    }
}

fn tag(n: &Handle) -> Option<String> {
    if let NodeData::Element { name, .. } = &n.data { Some(name.local.to_string()) } else { None }
}

fn apply_style(n: &Handle, c: &mut Ctx2) {
    if let Some(col) = attr(n, "color").and_then(|v| parse_color(&v)) { c.color = readable(col); }
    if let Some(face) = attr(n, "face") { c.family = face; }
    let Some(style) = attr(n, "style") else { return };
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().trim_end_matches("!important").trim());
        match k.as_str() {
            "color" => if let Some(col) = parse_color(v) { c.color = readable(col) },
            "font-size" => if let Some(s) = parse_len(v, c.size) { c.size = s },
            "font-weight" => c.weight = match v { "bold" | "bolder" => 700.0, "normal" => 400.0, n => n.parse().unwrap_or(c.weight) },
            "font-style" => c.italic = v == "italic",
            "font-family" => c.family = v.to_string(),
            "text-decoration" | "text-decoration-line" => { c.underline = v.contains("underline"); c.strike = v.contains("line-through"); }
            "text-align" => c.align = match v { "center" => 0.5, "right" => 1.0, _ => 0.0 },
            "background" | "background-color" => if c.link { } else if let Some(col) = parse_color(v) { c.background = Some(col) },
            _ => {}
        }
    }
}

impl Walker {
    fn flush(&mut self, bottom: f64) {
        let has_text = self.spans.iter().any(|s| !s.text.trim().is_empty());
        if has_text {
            // 合并空白、去掉首尾空白
            let mut spans = std::mem::take(&mut self.spans);
            let mut prev_space = true;
            for s in &mut spans {
                let mut out = String::new();
                for ch in s.text.chars() {
                    if ch == '\n' { out.push('\n'); prev_space = true; continue; }
                    if ch.is_whitespace() && ch != '\u{a0}' {
                        if !prev_space { out.push(' '); }
                        prev_space = true;
                    } else { out.push(ch); prev_space = false; }
                }
                s.text = out;
            }
            if let Some(last) = spans.iter_mut().rev().find(|s| !s.text.is_empty()) { last.text = last.text.trim_end().to_string(); }
            self.items.push(Item::Text {
                spans, align: self.align, indent: self.indent, top: self.pending_top, bottom, quote: self.quote,
                marker: self.marker.take(), line_height: 1.5,
            });
            self.pending_top = 0.0;
        } else {
            self.spans.clear();
            self.pending_top = self.pending_top.max(bottom);
        }
    }

    fn walk(&mut self, n: &Handle, c: &Ctx2) {
        for child in n.children.borrow().iter() {
            match &child.data {
                NodeData::Text { contents } => {
                    let mut s = Span::new(contents.borrow().to_string(), c.family.clone(), c.size, c.color);
                    s.weight = c.weight;
                    s.italic = c.italic;
                    s.underline = c.underline;
                    s.strike = c.strike;
                    s.paint.background = c.background;
                    self.spans.push(s);
                }
                NodeData::Element { .. } => self.element(child, c),
                _ => {}
            }
        }
    }

    fn element(&mut self, n: &Handle, parent: &Ctx2) {
        let t = tag(n).unwrap();
        let mut c = parent.clone();
        c.background = None;
        match t.as_str() {
            "style" | "head" | "title" | "script" => return,
            "b" | "strong" | "th" => c.weight = 700.0,
            "i" | "em" => c.italic = true,
            "u" => c.underline = true,
            "s" | "strike" | "del" => c.strike = true,
            "a" => { c.color = rgb(0x0000ee); c.underline = true; c.link = true; }
            "h1" => { c.size = parent.size * 2.0; c.weight = 700.0 }
            "h2" => { c.size = parent.size * 1.5; c.weight = 700.0 }
            "h3" => { c.size = parent.size * 1.17; c.weight = 700.0 }
            "table" => c.align = 0.0,
            _ => {}
        }
        apply_style(n, &mut c);
        let em = c.size as f64;
        match t.as_str() {
            "br" => { self.spans.push(Span::new("\n", c.family.clone(), c.size, c.color)); }
            "img" => {
                let src = attr(n, "src").unwrap_or_default();
                if let Some(b64) = src.split_once("base64,").map(|x| x.1) {
                    use base64::Engine;
                    if let Ok(png) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        self.flush(0.0);
                        let width = attr(n, "width").and_then(|w| w.trim_end_matches("px").parse().ok());
                        self.items.push(Item::Image { png, width, align: c.align, indent: self.indent });
                    }
                }
            }
            "hr" => { self.flush(0.0); self.items.push(Item::Rule); }
            "p" | "h1" | "h2" | "h3" | "h4" | "div" | "center" | "td" | "tr" | "tbody" | "body" | "html" | "blockquote" | "ul" | "ol" | "li" | "table" => {
                let margin = match t.as_str() { "p" | "blockquote" | "ul" | "ol" => em, "h1" => em * 0.67, "h2" => em * 0.83, "h3" => em, _ => 0.0 };
                self.flush(0.0);
                self.pending_top = self.pending_top.max(margin);
                let saved = (self.indent, self.quote, self.align);
                self.align = c.align;
                match t.as_str() {
                    "blockquote" => { self.quote += 1; self.indent += 14.0; }
                    "ul" | "ol" => { self.indent += 28.0; }
                    "li" => {
                        let ordered = n.parent.take().map(|p| { let p2 = p.upgrade(); n.parent.set(Some(p)); p2 }).flatten();
                        let is_ol = ordered.as_ref().and_then(tag).as_deref() == Some("ol");
                        let idx = ordered.map(|p| p.children.borrow().iter().filter(|x| tag(x).as_deref() == Some("li")).position(|x| std::rc::Rc::ptr_eq(x, n)).unwrap_or(0) + 1).unwrap_or(1);
                        self.marker = Some(if is_ol { format!("{idx}.") } else { "•".into() });
                    }
                    "table" if is_data_table(n) => {
                        self.items.push(grid(n, &c));
                        self.indent = saved.0; self.quote = saved.1; self.align = saved.2;
                        self.pending_top = 8.0;
                        return;
                    }
                    _ => {}
                }
                self.walk(n, &c);
                self.flush(margin);
                self.indent = saved.0; self.quote = saved.1; self.align = saved.2;
            }
            _ => self.walk(n, &c),
        }
    }
}

fn descendants(n: &Handle, f: &mut impl FnMut(&Handle)) {
    for c in n.children.borrow().iter() { f(c); descendants(c, f); }
}

/// 只含文字的表格（没有嵌套表格和图片，至少一行有两格）按网格显示；其余当作排版用表格拆开。
fn is_data_table(n: &Handle) -> bool {
    let (mut nested, mut img, mut multi) = (false, false, false);
    descendants(n, &mut |d| match tag(d).as_deref() {
        Some("table") => nested = true,
        Some("img") => img = true,
        Some("tr") => if d.children.borrow().iter().filter(|c| matches!(tag(c).as_deref(), Some("td" | "th"))).count() >= 2 { multi = true },
        _ => {}
    });
    !nested && !img && multi
}

fn grid(n: &Handle, c: &Ctx2) -> Item {
    let mut rows = vec![];
    let mut header = false;
    descendants(n, &mut |d| if tag(d).as_deref() == Some("tr") {
        let mut row = vec![];
        for cell in d.children.borrow().iter() {
            let Some(t) = tag(cell) else { continue };
            if t != "td" && t != "th" { continue }
            if t == "th" { header = true; }
            let mut w = Walker { items: vec![], spans: vec![], indent: 0.0, quote: 0, pending_top: 0.0, marker: None, align: 0.0 };
            let mut cc = c.clone();
            if t == "th" { cc.weight = 700.0; }
            apply_style(cell, &mut cc);
            w.walk(cell, &cc);
            let mut spans = w.spans;
            for it in w.items { if let Item::Text { spans: s, .. } = it { spans.extend(s); spans.push(Span::new("\n", BASE_FONT, c.size, c.color)); } }
            for s in &mut spans {
                if s.text == "\n" { continue; }
                s.text = s.text.split_whitespace().collect::<Vec<_>>().join(" ") + if s.text.ends_with(' ') { " " } else { "" };
            }
            while spans.last().is_some_and(|s| s.text == "\n" || s.text.is_empty()) { spans.pop(); }
            row.push(spans);
        }
        rows.push(row);
    });
    let border = attr(n, "border").is_some_and(|b| b != "0") || attr(n, "class").is_some_and(|c| c.contains("MsoTableGrid"));
    Item::Grid { rows, border, header }
}

pub fn build(cx: &mut Ctx, html: &str, width: f64) -> (DisplayList, u32) {
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).from_utf8().read_from(&mut html.as_bytes()).unwrap();
    let base = Ctx2 { color: rgb(0x1f2328), size: 16.0, weight: 400.0, italic: false, underline: false, strike: false, family: BASE_FONT.into(), align: 0.0, background: None, link: false };
    let mut w = Walker { items: vec![], spans: vec![], indent: 0.0, quote: 0, pending_top: 0.0, marker: None, align: 0.0 };
    w.walk(&dom.document, &base);
    w.flush(0.0);

    let pad = 16.0;
    let cw = width - pad * 2.0;
    let mut dl = DisplayList::default();
    let mut y = pad;
    let mut prev_bottom = 0.0f64;
    for it in w.items {
        match it {
            Item::Text { spans, align, indent, top, bottom, quote, marker, line_height } => {
                y += top.max(prev_bottom) - prev_bottom.min(top.max(prev_bottom));
                let x = pad + indent;
                let lw = (cw - indent) as f32;
                let layout = cx.layout(&spans, lw, line_height);
                if let Some(m) = marker {
                    let first = spans.first().cloned().unwrap();
                    let ml = cx.layout(&[Span::new(m, first.family.clone(), first.size, first.paint.color)], 40.0, line_height);
                    let mw = ml.width() as f64;
                    dl.ops.push(Op::Text { layout: ml, x: x - mw - 8.0, y, align: 0.0, width: 0.0 });
                }
                let h = layout.height() as f64;
                if quote > 0 {
                    for q in 0..quote {
                        let qx = pad + indent - 14.0 * (q + 1) as f64 + 2.0;
                        dl.ops.push(Op::Fill(Rect::new(qx, y, qx + 1.0, y + h), rgb(0xcccccc)));
                    }
                }
                dl.ops.push(Op::Text { layout, x, y, align, width: lw });
                y += h + bottom;
                prev_bottom = bottom;
            }
            Item::Image { png, width: want, align, indent } => {
                if let Some(img) = crate::decode_png(&png) {
                    let (iw, ih) = (img.image.width as f64, img.image.height as f64);
                    let w = want.unwrap_or(iw).min(cw - indent);
                    let h = ih * w / iw;
                    let x = pad + indent + (cw - indent - w) * align as f64;
                    dl.ops.push(Op::Image { rgba: img, rect: Rect::new(x, y, x + w, y + h) });
                    y += h + 8.0;
                    prev_bottom = 8.0;
                }
            }
            Item::Rule => {
                dl.ops.push(Op::Fill(Rect::new(pad, y + 8.0, pad + cw, y + 9.0), rgb(0xdddddd)));
                y += 17.0;
                prev_bottom = 0.0;
            }
            Item::Grid { rows, border, header } => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
                // 列宽：按每列最长内容的自然宽度分配，不超过可用宽度
                let mut natural = vec![0f64; cols];
                for r in &rows { for (i, cell) in r.iter().enumerate() {
                    let l = cx.layout(cell, f32::MAX, 1.5);
                    natural[i] = natural[i].max(l.width() as f64 + 16.0);
                }}
                let total: f64 = natural.iter().sum();
                let scale = if total > cw { cw / total } else { 1.0 };
                let widths: Vec<f64> = natural.iter().map(|w| w * scale).collect();
                let table_w: f64 = widths.iter().sum();
                y += 4.0;
                for (ri, r) in rows.iter().enumerate() {
                    let layouts: Vec<_> = r.iter().zip(&widths).map(|(cell, w)| cx.layout(cell, (*w - 16.0) as f32, 1.5)).collect();
                    let rh = layouts.iter().map(|l| l.height() as f64).fold(0.0, f64::max) + 12.0;
                    if header && ri == 0 { dl.ops.push(Op::Fill(Rect::new(pad, y, pad + table_w, y + rh), rgb(0xf0f1f3))); }
                    let mut x = pad;
                    for (l, w) in layouts.into_iter().zip(&widths) {
                        dl.ops.push(Op::Text { layout: l, x: x + 8.0, y: y + 6.0, align: 0.0, width: 0.0 });
                        if border { dl.ops.push(Op::Fill(Rect::new(x, y, x + 1.0, y + rh), rgb(0x999999))); }
                        x += w;
                    }
                    if border {
                        dl.ops.push(Op::Fill(Rect::new(x - 1.0, y, x, y + rh), rgb(0x999999)));
                        dl.ops.push(Op::Fill(Rect::new(pad, y, pad + table_w, y + 1.0), rgb(0x999999)));
                    } else {
                        dl.ops.push(Op::Fill(Rect::new(pad, y + rh - 1.0, pad + table_w, y + rh), rgb(0xeeeeee)));
                    }
                    y += rh;
                }
                if border { dl.ops.push(Op::Fill(Rect::new(pad, y - 1.0, pad + table_w, y), rgb(0x999999))); }
                y += 12.0;
                prev_bottom = 12.0;
            }
        }
    }
    let h = (y + pad).ceil().max(400.0) as u32;
    (dl, h)
}
