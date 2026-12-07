//! 方案 B 的绘制基础：Parley 排字，anyrender + vello_cpu 绘制，不经过任何 HTML/CSS 引擎。
//! 布局先生成显示列表（知道总高度），再一次性画到图片上。

pub mod composer;
pub mod reader;

use anyrender::{AntiAliasing, ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use kurbo::{Affine, BezPath, Rect, RoundedRect, Stroke};
use parley::{FontContext, Layout, LayoutContext, PositionedLayoutItem, StyleProperty};
use peniko::{Color, Fill};
use std::borrow::Cow;

/// Parley 的画笔：文字颜色，以及（可选的）文字背景色。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Paint {
    pub color: [u8; 4],
    pub background: Option<[u8; 4]>,
}

pub fn rgb(hex: u32) -> [u8; 4] {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]
}
pub fn rgba(hex: u32, a: f32) -> [u8; 4] {
    let [r, g, b, _] = rgb(hex);
    [r, g, b, (a * 255.0).round() as u8]
}
fn color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// 一段同样式的文字。
#[derive(Clone, Debug)]
pub struct Span {
    pub text: String,
    pub family: Cow<'static, str>,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub letter_spacing: f32,
    pub paint: Paint,
}

impl Span {
    pub fn new(text: impl Into<String>, family: impl Into<Cow<'static, str>>, size: f32, c: [u8; 4]) -> Self {
        Span {
            text: text.into(),
            family: family.into(),
            size,
            weight: 400.0,
            italic: false,
            underline: false,
            strike: false,
            letter_spacing: 0.0,
            paint: Paint { color: c, background: None },
        }
    }
}

pub struct Ctx {
    pub fonts: FontContext,
    pub layouts: LayoutContext<Paint>,
}

impl Default for Ctx {
    fn default() -> Self {
        Ctx { fonts: FontContext::new(), layouts: LayoutContext::new() }
    }
}

impl Ctx {
    /// 排一段多样式文字。`line_height` 是字号的倍数（与 CSS 无单位 line-height 相同）。
    pub fn layout(&mut self, spans: &[Span], max_width: f32, line_height: f32) -> Layout<Paint> {
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        let mut b = self.layouts.ranged_builder(&mut self.fonts, &text, 1.0, true);
        if let Some(first) = spans.first() {
            b.push_default(StyleProperty::FontSize(first.size));
        }
        b.push_default(StyleProperty::LineHeight(parley::LineHeight::FontSizeRelative(line_height)));
        let mut start = 0;
        for s in spans {
            let r = start..start + s.text.len();
            start = r.end;
            b.push(parley::FontFamily::Source(s.family.clone()), r.clone());
            b.push(StyleProperty::FontSize(s.size), r.clone());
            b.push(StyleProperty::LineHeight(parley::LineHeight::Absolute(s.size * line_height)), r.clone());
            b.push(StyleProperty::FontWeight(parley::FontWeight::new(s.weight)), r.clone());
            if s.italic {
                b.push(StyleProperty::FontStyle(parley::FontStyle::Italic), r.clone());
            }
            b.push(StyleProperty::Underline(s.underline), r.clone());
            b.push(StyleProperty::Strikethrough(s.strike), r.clone());
            if s.letter_spacing != 0.0 {
                b.push(StyleProperty::LetterSpacing(s.letter_spacing), r.clone());
            }
            b.push(StyleProperty::Brush(s.paint), r);
        }
        let mut layout = b.build(&text);
        layout.break_all_lines(Some(max_width));
        layout
    }
}

/// 显示列表中的一项。
pub enum Op {
    Fill(Rect, [u8; 4]),
    RoundFill(RoundedRect, [u8; 4]),
    RoundStroke(RoundedRect, f64, [u8; 4]),
    Path(BezPath, Affine, f64, [u8; 4]),
    /// 文字：左上角位置，以及对齐方式（0 左，0.5 居中，1 右）和对齐宽度。
    Text { layout: Layout<Paint>, x: f64, y: f64, align: f32, width: f32 },
    Image { rgba: peniko::ImageBrush, rect: Rect },
}

#[derive(Default)]
pub struct DisplayList {
    pub ops: Vec<Op>,
}

impl DisplayList {
    pub fn render(&self, width: u32, height: u32, background: [u8; 4]) -> Vec<u8> {
        let mut renderer = VelloCpuImageRenderer::new(width, height);
        let mut buf = vec![0u8; (width * height * 4) as usize];
        renderer.render(
            |scene| {
                scene.fill(Fill::NonZero, Affine::IDENTITY, color(background), None,
                    &Rect::new(0.0, 0.0, width as f64, height as f64), AntiAliasing::Enabled);
                for op in &self.ops {
                    paint_op(scene, op);
                }
            },
            &mut buf,
        );
        buf
    }
}

/// 行内某一行相对于对齐宽度的水平偏移。
pub fn line_shift(advance: f32, align: f32, width: f32) -> f64 {
    ((width - advance).max(0.0) * align) as f64
}

fn paint_op(scene: &mut impl PaintScene, op: &Op) {
    match op {
        Op::Fill(r, c) => scene.fill(Fill::NonZero, Affine::IDENTITY, color(*c), None, r, AntiAliasing::Enabled),
        Op::RoundFill(r, c) => scene.fill(Fill::NonZero, Affine::IDENTITY, color(*c), None, r, AntiAliasing::Enabled),
        Op::RoundStroke(r, w, c) => scene.stroke(&Stroke::new(*w), Affine::IDENTITY, color(*c), None, r, AntiAliasing::Enabled),
        Op::Path(p, t, w, c) => {
            let stroke = Stroke::new(*w).with_caps(kurbo::Cap::Round).with_join(kurbo::Join::Round);
            scene.stroke(&stroke, *t, color(*c), None, p, AntiAliasing::Enabled)
        }
        Op::Image { rgba, rect } => {
            let sx = rect.width() / rgba.image.width as f64;
            let sy = rect.height() / rgba.image.height as f64;
            scene.draw_image(rgba.as_ref(), Affine::translate((rect.x0, rect.y0)) * Affine::scale_non_uniform(sx, sy));
        }
        Op::Text { layout, x, y, align, width } => {
            for line in layout.lines() {
                let shift = line_shift(line.metrics().advance, *align, *width);
                let t = Affine::translate((x + shift, *y));
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(g) = item else { continue };
                    let style = g.style();
                    let run = g.run();
                    let m = run.font_metrics();
                    let x0 = g.offset() as f64;
                    let base = g.baseline() as f64;
                    if let Some(bg) = style.brush.background {
                        let r = Rect::new(x0, base - m.ascent as f64, x0 + g.advance() as f64, base + m.descent as f64);
                        scene.fill(Fill::NonZero, t, color(bg), None, &r, AntiAliasing::Enabled);
                    }
                    let c = color(style.brush.color);
                    let coords: Vec<i16> = run.normalized_coords().iter().map(|c| c.to_bits()).collect();
                    scene.draw_glyphs(
                        run.font(), run.font_size(), true, &coords, kurbo::Vec2::ZERO, Fill::NonZero,
                        &anyrender::Paint::from(c), 1.0, t, None,
                        g.positioned_glyphs().map(|p| anyrender::Glyph { id: p.id as _, x: p.x, y: p.y }),
                        AntiAliasing::Enabled,
                    );
                    let deco = |offset: f32, size: f32| {
                        let size = size.max(1.0) as f64;
                        let y = base - offset as f64;
                        Rect::new(x0, y, x0 + g.advance() as f64, y + size)
                    };
                    if style.underline.is_some() {
                        scene.fill(Fill::NonZero, t, c, None, &deco(m.underline_offset, m.underline_size), AntiAliasing::Enabled);
                    }
                    if style.strikethrough.is_some() {
                        scene.fill(Fill::NonZero, t, c, None, &deco(m.strikethrough_offset, m.strikethrough_size), AntiAliasing::Enabled);
                    }
                }
            }
        }
    }
}

pub fn decode_png(bytes: &[u8]) -> Option<peniko::ImageBrush> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(peniko::ImageBrush::new(peniko::ImageData {
        data: peniko::Blob::new(std::sync::Arc::new(img.into_raw())),
        format: peniko::ImageFormat::Rgba8,
        alpha_type: peniko::ImageAlphaType::Alpha,
        width: w,
        height: h,
    }))
}

pub fn save_png(path: &std::path::Path, rgba: &[u8], w: u32, h: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // vello_cpu 输出预乘 alpha，这里背景不透明，直接保存。
    image::save_buffer(path, rgba, w, h, image::ColorType::Rgba8).unwrap();
}
