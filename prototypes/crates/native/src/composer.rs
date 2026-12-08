//! 方案 B 的写信框：直接用 Parley 排版文档模型，自己画工具栏、列表符号、引用、图片、选区、光标和输入法候选文字。
//! 尺寸、颜色照搬应用 style.css 中 `.composer-pane`、`.toolbar`、`.editor` 的值，以及浏览器默认的列表和引用缩进。

use crate::{Ctx, DisplayList, Op, Span, rgb, rgba};
use editor_model::{BlockKind, Pos, View};
use kurbo::{Affine, BezPath, Rect, RoundedRect, Shape};
use parley::{Affinity, Cursor, Selection};

const FONT: &str = "system-ui, -apple-system, \"Segoe UI\", \"PingFang SC\", \"Microsoft YaHei\", \"Noto Sans CJK SC\", sans-serif";
const TEXT: u32 = 0x1d2125;
const MUTED: u32 = 0x676c74;
const LINE: u32 = 0xe6e3dc;
const PANEL: u32 = 0xffffff;
const PANEL2: u32 = 0xfaf9f6;
const ACCENT: u32 = 0x1f5b3f;
const LINK: u32 = 0x0000ee;
const SIZE: f32 = 14.5;
const LH: f32 = 1.6;

const ICONS: [&str; 4] = [
    "M9 6.5h11M9 12h11M9 17.5h11",
    "M10 6.5h10M10 12h10M10 17.5h10M4 5l1.5-1v5M3.5 14.5c.3-.9 2.5-1 2.5.3 0 1-2.5 2-2.5 3.2H6",
    "M10 14a4 4 0 0 0 5.66 0l3-3a4 4 0 0 0-5.66-5.66l-1 1M14 10a4 4 0 0 0-5.66 0l-3 3a4 4 0 0 0 5.66 5.66l1-1",
    "M5 5h12M11 5L8 19M14 14l6 6M20 14l-6 6",
];

/// 画整个写信框（含外围舞台），返回显示列表和总高度。宽度与基准截图相同：640。
pub fn build(cx: &mut Ctx, view: &View) -> (DisplayList, u32) {
    let mut dl = DisplayList::default();
    let (stage_pad, pane_x, pane_w) = (16.0, 16.0, 608.0);
    let pane_y = stage_pad;
    // 工具栏：上下 5px 内边距，按钮 28px 高，下边框 1px。
    let tb_y = pane_y + 1.0;
    let tb_h = 38.0;
    let mut ops_tb = vec![Op::Fill(Rect::new(pane_x + 1.0, tb_y, pane_x + pane_w - 1.0, tb_y + tb_h), rgb(PANEL2))];
    ops_tb.push(Op::Fill(Rect::new(pane_x + 1.0, tb_y + tb_h, pane_x + pane_w - 1.0, tb_y + tb_h + 1.0), rgb(LINE)));
    let mut bx = pane_x + 1.0 + 6.0;
    let by = tb_y + 5.0;
    let label = |cx: &mut Ctx, t: &str, italic: bool, underline: bool, family: &'static str| {
        let mut s = Span::new(t, family, 14.0, rgb(MUTED));
        s.weight = 600.0;
        s.italic = italic;
        s.underline = underline;
        cx.layout(&[s], 100.0, 1.45)
    };
    for (t, it, u, fam) in [("B", false, false, FONT), ("I", true, false, "Georgia, serif"), ("U", false, true, FONT)] {
        let l = label(cx, t, it, u, fam);
        let w = l.width() as f64;
        ops_tb.push(Op::Text { y: by + (28.0 - l.height() as f64) / 2.0, x: bx + (30.0 - w) / 2.0, layout: l, align: 0.0, width: 0.0 });
        bx += 30.0 + 2.0;
    }
    let mut sep = |bx: &mut f64, ops: &mut Vec<Op>| {
        ops.push(Op::Fill(Rect::new(*bx + 4.0, by + 5.0, *bx + 5.0, by + 23.0), rgb(LINE)));
        *bx += 9.0 + 2.0;
    };
    sep(&mut bx, &mut ops_tb);
    for (i, d) in ICONS.iter().enumerate() {
        let mut p = BezPath::from_svg(d).unwrap();
        if i == 0 {
            // 项目符号的三个圆点
            for cy in [6.5, 12.0, 17.5] {
                p.extend(kurbo::Circle::new((4.5, cy), 0.9).path_elements(0.1));
            }
        }
        let t = Affine::translate((bx + 7.0, by + 6.0)) * Affine::scale(16.0 / 24.0);
        ops_tb.push(Op::Path(p, t, 1.8, rgb(MUTED)));
        bx += 30.0 + 2.0;
        if i == 1 {
            sep(&mut bx, &mut ops_tb);
        }
    }

    // 编辑区
    let ed_x = pane_x + 1.0 + 16.0;
    let ed_w = (pane_w - 2.0 - 32.0) as f32;
    let mut y = tb_y + tb_h + 1.0 + 14.0;
    let mut prev_margin = 0.0f64;
    let mut first = true;
    let mut ops_ed = vec![];
    let blocks = &view.doc.blocks;
    for (bi, b) in blocks.iter().enumerate() {
        let is_list = b.is_list();
        let prev_list = bi > 0 && blocks[bi - 1].is_list() && std::mem::discriminant(&blocks[bi - 1].kind) == std::mem::discriminant(&b.kind);
        let next_list = blocks.get(bi + 1).is_some_and(|n| std::mem::discriminant(&n.kind) == std::mem::discriminant(&b.kind));
        let (top, bottom, indent) = match b.kind {
            BlockKind::Quote => (SIZE as f64, SIZE as f64, 40.0),
            BlockKind::Div => (0.0, 0.0, 0.0),
            _ if is_list => (if prev_list { 0.0 } else { SIZE as f64 }, if next_list { 0.0 } else { SIZE as f64 }, 40.0),
            _ => (0.0, 10.0, 0.0),
        };
        // 相邻外边距折叠（第一块的上边距并入编辑区内边距之外，不折叠）
        y += if first { top } else { top.max(prev_margin) - prev_margin };
        first = false;
        let x = ed_x + indent;
        let w = ed_w - indent as f32 - if matches!(b.kind, BlockKind::Quote) { 40.0 } else { 0.0 };
        if let BlockKind::Image { image } = &b.kind {
            if let Some(img) = crate::decode_png(&image.bytes) {
                let (iw, ih) = (img.image.width as f64, img.image.height as f64);
                let scale = (w as f64 / iw).min(1.0);
                ops_ed.push(Op::Image { rgba: img, rect: Rect::new(x, y, x + iw * scale, y + ih * scale) });
                y += ih * scale;
            }
        } else {
            let spans: Vec<Span> = b.runs.iter().map(|r| {
                let st = &r.style;
                let mut s = Span::new(r.text.clone(), FONT, SIZE, rgb(if st.link.is_some() { LINK } else { TEXT }));
                s.weight = if st.bold { 700.0 } else { 400.0 };
                s.italic = st.italic;
                s.underline = st.underline || st.link.is_some() || st.preedit;
                s
            }).collect();
            let layout = cx.layout(&spans, w, LH);
            // 选区：按文字段的选中标记取字节范围
            let mut pos = 0;
            for r in &b.runs {
                let end = pos + r.text.len();
                if r.style.selected {
                    let sel = Selection::new(Cursor::from_byte_index(&layout, pos, Affinity::Downstream), Cursor::from_byte_index(&layout, end, Affinity::Upstream));
                    for (bb, _) in sel.geometry(&layout) {
                        ops_ed.push(Op::Fill(Rect::new(x + bb.x0, y + bb.y0, x + bb.x1, y + bb.y1), rgba(ACCENT, 0.22)));
                    }
                }
                pos = end;
            }
            // 列表符号
            if let Some(line) = layout.lines().next() {
                let base = line.metrics().baseline as f64;
                match b.kind {
                    BlockKind::Bullet => {
                        let c = kurbo::Circle::new((x - 16.0, y + base - SIZE as f64 * 0.3), 2.6);
                        ops_ed.push(Op::RoundFill(RoundedRect::from_rect(c.bounding_box(), 2.6), rgb(TEXT)));
                    }
                    BlockKind::Numbered(n) => {
                        let l = cx.layout(&[Span::new(format!("{n}. "), FONT, SIZE, rgb(TEXT))], 100.0, LH);
                        let lw = l.width() as f64;
                        ops_ed.push(Op::Text { layout: l, x: x - lw, y, align: 0.0, width: 0.0 });
                    }
                    _ => {}
                }
            }
            if let Some(Pos { block, offset }) = view.caret
                && block == bi
            {
                let g = Cursor::from_byte_index(&layout, offset, Affinity::Upstream).geometry(&layout, 1.0);
                ops_ed.push(Op::Fill(Rect::new(x + g.x0, y + g.y0, x + g.x0 + 1.0, y + g.y1), rgb(TEXT)));
            }
            let h = layout.height() as f64;
            ops_ed.push(Op::Text { layout, x, y, align: 0.0, width: w });
            y += h;
        }
        y += bottom;
        prev_margin = bottom;
    }
    // 最后一块的下边距留在编辑区内（浏览器中 contenteditable 是块格式化上下文，不与内边距折叠）
    let pane_bottom = y + 14.0 + 1.0;
    let height = (pane_bottom + stage_pad).ceil() as u32;
    let pane = RoundedRect::new(pane_x, pane_y, pane_x + pane_w, pane_bottom, 8.0);
    dl.ops.push(Op::RoundStroke(RoundedRect::new(pane_x - 1.5, pane_y - 1.5, pane_x + pane_w + 1.5, pane_bottom + 1.5, 9.5), 3.0, rgba(ACCENT, 0.22)));
    dl.ops.push(Op::RoundFill(pane, rgb(PANEL)));
    // 工具栏背景只在圆角内
    dl.ops.extend(ops_tb);
    dl.ops.extend(ops_ed);
    dl.ops.push(Op::RoundStroke(RoundedRect::new(pane_x + 0.5, pane_y + 0.5, pane_x + pane_w - 0.5, pane_bottom - 0.5, 7.5), 1.0, rgb(ACCENT)));
    (dl, height)
}
