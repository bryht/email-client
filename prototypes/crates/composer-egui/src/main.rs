//! 方案 D：egui。正文用一个多行 TextEdit + 自定义 layouter（LayoutJob）显示格式，
//! 选区和光标由 TextEdit 自己画；输入法候选文字按 egui 的做法插进文字并加下划线。
//! egui 的 TextEdit 里不能放图片、没有段落间距和悬挂缩进，图片只能把编辑区拆成前后两段。
//! 截图用 egui_software_backend 在 CPU 上渲染。

use editor_model::{BlockKind, Doc, View};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Stroke, Vec2};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::path::Path;
use std::sync::Arc;

const TEXT: Color32 = Color32::from_rgb(0x1d, 0x21, 0x25);
const MUTED: Color32 = Color32::from_rgb(0x67, 0x6c, 0x74);
const LINE: Color32 = Color32::from_rgb(0xe6, 0xe3, 0xdc);
const PANEL2: Color32 = Color32::from_rgb(0xfa, 0xf9, 0xf6);
const ACCENT: Color32 = Color32::from_rgb(0x1f, 0x5b, 0x3f);
const LINK: Color32 = Color32::from_rgb(0, 0, 0xee);
const SIZE: f32 = 14.5;
const LH: f32 = 14.5 * 1.6;

fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::empty();
    let load = |p: &str| Arc::new(FontData::from_owned(std::fs::read(p).unwrap()));
    f.font_data.insert("inter".into(), load("/usr/share/fonts/opentype/inter/Inter-Regular.otf"));
    f.font_data.insert("inter-bold".into(), load("/usr/share/fonts/opentype/inter/Inter-Bold.otf"));
    f.font_data.insert("inter-italic".into(), load("/usr/share/fonts/opentype/inter/Inter-Italic.otf"));
    // egui 没有系统字体回退，中文字体必须由应用自己找到并加载。
    f.font_data.insert("cjk".into(), load("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc"));
    f.families.insert(FontFamily::Proportional, vec!["inter".into(), "cjk".into()]);
    f.families.insert(FontFamily::Monospace, vec!["inter".into(), "cjk".into()]);
    f.families.insert(FontFamily::Name("bold".into()), vec!["inter-bold".into(), "cjk".into()]);
    f.families.insert(FontFamily::Name("italic".into()), vec!["inter-italic".into(), "cjk".into()]);
    f
}

/// 一段可编辑文字：纯文本缓冲区 + 每个字节区间的格式。
struct Segment {
    text: String,
    job: LayoutJob,
    /// 选区（字符下标）或光标。
    cursor: Option<CCursorRange>,
}

fn fmt(bold: bool, italic: bool, color: Color32, underline: bool) -> TextFormat {
    let family = if bold { FontFamily::Name("bold".into()) } else if italic { FontFamily::Name("italic".into()) } else { FontFamily::Proportional };
    TextFormat {
        font_id: FontId::new(SIZE, family),
        line_height: Some(LH),
        color,
        underline: if underline { Stroke::new(1.0, color) } else { Stroke::NONE },
        ..Default::default()
    }
}

/// 把文档按图片拆成几段可编辑文字，图片单独显示。
fn segments(view: &View) -> Vec<Result<Segment, Vec<u8>>> {
    let mut out = vec![];
    let mut cur = Segment { text: String::new(), job: LayoutJob::default(), cursor: None };
    let blocks = &view.doc.blocks;
    for (bi, b) in blocks.iter().enumerate() {
        if let BlockKind::Image { image } = &b.kind {
            out.push(Ok(std::mem::replace(&mut cur, Segment { text: String::new(), job: LayoutJob::default(), cursor: None })));
            out.push(Err(image.bytes.to_vec()));
            continue;
        }
        if !cur.text.is_empty() {
            // 段落间距：egui 没有段落外边距，用一行小号空行代替。
            let gap = if b.is_list() && blocks[bi - 1].is_list() { None } else { Some(if b.is_list() || matches!(b.kind, BlockKind::Quote) || blocks[bi - 1].is_list() || matches!(blocks[bi-1].kind, BlockKind::Quote) { SIZE } else { 10.0 }) };
            let mut f = fmt(false, false, TEXT, false);
            push(&mut cur, "\n", f.clone(), 0.0);
            if let Some(g) = gap {
                f.font_id.size = 1.0;
                f.line_height = Some(g);
                push(&mut cur, "\n", f, 0.0);
            }
        }
        let indent = match b.kind { BlockKind::Bullet | BlockKind::Numbered(_) | BlockKind::Quote => 40.0, _ => 0.0 };
        match b.kind {
            BlockKind::Bullet => push(&mut cur, "•  ", fmt(false, false, TEXT, false), 22.0),
            BlockKind::Numbered(n) => push(&mut cur, &format!("{n}. "), fmt(false, false, TEXT, false), 24.0),
            _ => {}
        }
        let mut first = !b.is_list();
        let start_chars = cur.text.chars().count();
        let mut pos = 0;
        for r in &b.runs {
            let st = &r.style;
            let color = if st.link.is_some() { LINK } else { TEXT };
            push(&mut cur, &r.text, fmt(st.bold, st.italic, color, st.underline || st.link.is_some() || st.preedit), if first { indent } else { 0.0 });
            first = false;
            let a = start_chars + b.text()[..pos].chars().count();
            let z = a + r.text.chars().count();
            if st.selected { cur.cursor = Some(CCursorRange::two(CCursor::new(a), CCursor::new(z))); }
            pos += r.text.len();
        }
        if let Some(c) = view.caret.filter(|c| c.block == bi) {
            let at = start_chars + b.text()[..c.offset].chars().count();
            cur.cursor = Some(CCursorRange::one(CCursor::new(at)));
        }
    }
    out.push(Ok(cur));
    out
}

fn push(s: &mut Segment, text: &str, format: TextFormat, leading: f32) {
    let start = s.text.len();
    s.text.push_str(text);
    s.job.text.push_str(text);
    s.job.sections.push(egui::text::LayoutSection { leading_space: leading, byte_range: start..s.text.len(), format });
}

fn ui(ctx: &egui::Context, segs: &mut [Result<Segment, Vec<u8>>], textures: &[Option<egui::TextureHandle>]) {
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(PANEL2).inner_margin(16.0)).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let frame = egui::Frame::NONE.fill(Color32::WHITE).stroke(Stroke::new(1.0, ACCENT)).corner_radius(8.0);
        let resp = frame.show(ui, |ui| {
            ui.set_width(606.0);
            // 工具栏
            let (tb, _) = ui.allocate_exact_size(Vec2::new(606.0, 39.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(Rect::from_min_size(tb.min, Vec2::new(606.0, 38.0)), egui::CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 }, PANEL2);
            p.hline(tb.x_range(), tb.min.y + 38.5, Stroke::new(1.0, LINE));
            let mut x = tb.min.x + 6.0;
            let cy = tb.min.y + 19.0;
            for (t, fam) in [("B", "bold"), ("I", "italic"), ("U", "")] {
                let family = if fam.is_empty() { FontFamily::Proportional } else { FontFamily::Name(fam.into()) };
                let g = p.layout_no_wrap(t.into(), FontId::new(14.0, family), MUTED);
                let w = g.size().x;
                p.galley(Pos2::new(x + (30.0 - w) / 2.0, cy - g.size().y / 2.0), g.clone(), MUTED);
                if t == "U" { p.hline((x + (30.0 - w) / 2.0)..=(x + (30.0 + w) / 2.0), cy + 7.0, Stroke::new(1.0, MUTED)); }
                x += 32.0;
            }
            let sep = |x: &mut f32| { p.vline(*x + 4.5, (cy - 9.0)..=(cy + 9.0), Stroke::new(1.0, LINE)); *x += 11.0; };
            sep(&mut x);
            let s = Stroke::new(1.2, MUTED);
            for i in 0..2 {
                for k in 0..3 {
                    let y = cy - 3.7 + k as f32 * 3.7;
                    p.hline((x + 13.0)..=(x + 20.3), y, s);
                    if i == 0 { p.circle_filled(Pos2::new(x + 10.0, y), 0.9, MUTED); }
                }
                if i == 1 { p.text(Pos2::new(x + 9.5, cy), egui::Align2::CENTER_CENTER, "1", FontId::proportional(7.0), MUTED); }
                x += 32.0;
            }
            sep(&mut x);
            p.circle_stroke(Pos2::new(x + 13.0, cy + 2.0), 2.6, s);
            p.circle_stroke(Pos2::new(x + 17.0, cy - 2.0), 2.6, s);
            x += 32.0;
            p.text(Pos2::new(x + 15.0, cy), egui::Align2::CENTER_CENTER, "Tx", FontId::proportional(11.0), MUTED);
            // 编辑区
            egui::Frame::NONE.inner_margin(egui::Margin { left: 16, right: 16, top: 14, bottom: 14 }).show(ui, |ui| {
                ui.set_width(574.0);
                for (i, seg) in segs.iter_mut().enumerate() {
                    match seg {
                        Ok(seg) => {
                            let id = egui::Id::new(("seg", i));
                            if let Some(c) = seg.cursor {
                                let mut st = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                                st.cursor.set_char_range(Some(c));
                                st.store(ui.ctx(), id);
                                ui.memory_mut(|m| m.request_focus(id));
                            }
                            let job = seg.job.clone();
                            let mut layouter = |ui: &egui::Ui, _t: &dyn egui::TextBuffer, w: f32| {
                                let mut j = job.clone();
                                j.wrap.max_width = w;
                                ui.fonts_mut(|f| f.layout_job(j))
                            };
                            ui.add(egui::TextEdit::multiline(&mut seg.text).id(id).frame(egui::Frame::NONE).margin(Vec2::ZERO)
                                .desired_width(574.0).desired_rows(1).layouter(&mut layouter));
                        }
                        Err(_) => {
                            if let Some(t) = &textures[i] {
                                ui.add_space(4.0);
                                ui.image((t.id(), t.size_vec2()));
                                ui.add_space(10.0);
                            }
                        }
                    }
                }
            });
        });
        let r = resp.response.rect;
        ui.painter().rect_stroke(r.expand(1.5), 9.5, Stroke::new(3.0, Color32::from_rgba_unmultiplied(31, 91, 63, 56)), egui::StrokeKind::Middle);
    });
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    let doc = Doc::parse_html(&html);
    let states: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("corpus/composer/states.json")).unwrap()).unwrap();
    for (name, spec) in states.as_object().unwrap() {
        let view = doc.view(&doc.overlay_from_state(spec));
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        ctx.global_style_mut(|s| {
            s.visuals = egui::Visuals::light();
            s.visuals.selection.bg_fill = Color32::from_rgb(0xc9, 0xd6, 0xcf);
            s.visuals.text_cursor.stroke = Stroke::new(1.0, TEXT);
            s.visuals.text_cursor.blink = false;
        });
        let mut segs = segments(&view);
        let (w, h) = (640usize, 640usize);
        let mut textures: Vec<Option<egui::TextureHandle>> = vec![];
        let mut sw = EguiSoftwareRender::new(ColorFieldOrder::Rgba);
        let mut buf = vec![[0u8; 4]; w * h];
        let mut used_h = h as f32;
        // 跑几帧：第一帧加载字体和图片，之后焦点和选区才生效。
        for frame in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32, h as f32))),
                ..Default::default()
            };
            if textures.is_empty() {
                textures = segs.iter().map(|s| match s {
                    Err(png) => {
                        let img = image::load_from_memory(png).unwrap().to_rgba8();
                        let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                        Some(ctx.load_texture("img", ci, Default::default()))
                    }
                    Ok(_) => None,
                }).collect();
            }
            let out = ctx.run(input, |ctx| ui(ctx, &mut segs, &textures));
            used_h = ctx.used_rect().max.y;
            let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            buf.iter_mut().for_each(|p| *p = [0xfa, 0xf9, 0xf6, 255]);
            sw.render(&mut BufferMutRef::new(&mut buf, w, h), &prims, &out.textures_delta, 1.0);
            let _ = frame;
        }
        let _ = used_h;
        let bytes: Vec<u8> = buf.iter().flatten().copied().collect();
        let mut img = image::RgbaImage::from_raw(w as u32, h as u32, bytes).unwrap();
        // 裁到写信框底部再加 16px 舞台边距
        let bottom = (0..h).rev().find(|&y| (0..w).any(|x| img.get_pixel(x as u32, y as u32).0 != [0xfa, 0xf9, 0xf6, 255])).unwrap_or(h - 1);
        let crop = image::imageops::crop(&mut img, 0, 0, w as u32, (bottom + 1 + 14).min(h) as u32).to_image();
        let path = root.join(format!("out/shots/composer/{name}/egui.png"));
        crop.save(&path).unwrap();
        println!("{name}: {}x{}", crop.width(), crop.height());
    }
}
