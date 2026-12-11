//! 方案 C：Slint。Slint 的可编辑控件 TextInput 只支持单一样式的纯文本（没有粗体/斜体/链接段落，
//! 也不能设行高），只读的 StyledText 不能编辑、也不提供光标和选区几何。所以按 Slint 自带能力，
//! 写信框只能是纯文本 TextInput；要做富文本就得像方案 B 那样自己排字后以图片形式交给 Slint。
//! 截图用 Slint 的软件渲染器在 CPU 上完成。

use editor_model::{BlockKind, Doc, View};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::Rgb8Pixel;
use slint::platform::{Platform, WindowAdapter};
use std::path::Path;
use std::rc::Rc;

slint::slint! {
    #[edition = "1.19"]
    export component Composer inherits Window {
        width: 640px;
        height: 700px;
        background: #faf9f6;
        default-font-family: "Inter";
        in property <string> body;
        in property <string> signature;
        in property <image> pasted;
        out property <length> pane-bottom: pane.y + pane.height;
        public function select(a: int, b: int) { input.focus(); input.set-selection-offsets(a, b); }
        Rectangle { x: 14.5px; y: 14.5px; width: 611px; height: pane.height + 3px; border-radius: 9.5px; border-width: 3px; border-color: #1f5b3f38; }
        pane := Rectangle {
            x: 16px; y: 16px; width: 608px; height: lay.preferred-height;
            background: white; border-radius: 8px; clip: true;
            lay := VerticalLayout {
                padding: 1px;
                spacing: 0px;
                Rectangle {
                    height: 38px; background: #faf9f6;
                    HorizontalLayout {
                        padding-left: 6px; spacing: 2px; alignment: start;
                        Text { width: 30px; text: "B"; font-weight: 600; font-size: 14px; color: #676c74; horizontal-alignment: center; vertical-alignment: center; }
                        Text { width: 30px; text: "I"; font-italic: true; font-family: "DejaVu Serif"; font-weight: 600; font-size: 14px; color: #676c74; horizontal-alignment: center; vertical-alignment: center; }
                        Rectangle { width: 30px;
                            Text { text: "U"; font-weight: 600; font-size: 14px; color: #676c74; }
                            Rectangle { y: parent.height / 2 + 7px; height: 1px; width: 9px; background: #676c74; }
                        }
                        Rectangle { width: 9px; Rectangle { width: 1px; height: 18px; background: #e6e3dc; } }
                        Rectangle { width: 30px; Path { width: 16px; height: 16px; viewbox-width: 24; viewbox-height: 24; stroke: #676c74; stroke-width: 1.2px; commands: "M9 6.5h11M9 12h11M9 17.5h11M4 6.5h1M4 12h1M4 17.5h1"; } }
                        Rectangle { width: 30px; Path { width: 16px; height: 16px; viewbox-width: 24; viewbox-height: 24; stroke: #676c74; stroke-width: 1.2px; commands: "M10 6.5h10M10 12h10M10 17.5h10M4 5l1.5-1v5M3.5 14.5c.3-.9 2.5-1 2.5.3 0 1-2.5 2-2.5 3.2H6"; } }
                        Rectangle { width: 9px; Rectangle { width: 1px; height: 18px; background: #e6e3dc; } }
                        Rectangle { width: 30px; Path { width: 16px; height: 16px; viewbox-width: 24; viewbox-height: 24; stroke: #676c74; stroke-width: 1.2px; commands: "M10 14a4 4 0 0 0 5.66 0l3-3a4 4 0 0 0-5.66-5.66l-1 1M14 10a4 4 0 0 0-5.66 0l-3 3a4 4 0 0 0 5.66 5.66l1-1"; } }
                        Rectangle { width: 30px; Path { width: 16px; height: 16px; viewbox-width: 24; viewbox-height: 24; stroke: #676c74; stroke-width: 1.2px; commands: "M5 5h12M11 5L8 19M14 14l6 6M20 14l-6 6"; } }
                    }
                }
                Rectangle { height: 1px; background: #e6e3dc; }
                VerticalLayout {
                    padding-left: 16px; padding-right: 16px; padding-top: 14px; padding-bottom: 14px; spacing: 10px;
                    input := TextInput {
                        text: body; wrap: word-wrap; font-size: 14.5px; color: #1d2125;
                        selection-background-color: #c9d6cf; selection-foreground-color: #1d2125;
                    }
                    HorizontalLayout { alignment: start; Image { source: pasted; width: 320px; height: 140px; } }
                    Text { text: signature; font-size: 14.5px; color: #1d2125; }
                }
            }
            Rectangle { border-radius: 8px; border-width: 1px; border-color: #1f5b3f; }
        }
    }
}

struct Headless(Rc<MinimalSoftwareWindow>);
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// TextInput 只能放纯文本：块之间空一行，列表和引用用文字前缀表示。返回文字、每块起点（字节）和图片、落款。
fn plain(view: &View) -> (String, Vec<usize>, Option<Vec<u8>>, String) {
    let mut s = String::new();
    let mut starts = vec![];
    let mut img = None;
    let mut sig = String::new();
    let blocks = &view.doc.blocks;
    for (i, b) in blocks.iter().enumerate() {
        match &b.kind {
            BlockKind::Image { image } => { img = Some(image.bytes.to_vec()); starts.push(s.len()); continue; }
            BlockKind::Signature => { sig = b.text(); starts.push(s.len()); continue; }
            _ => {}
        }
        if !s.is_empty() {
            s.push('\n');
            if !(b.is_list() && blocks[i - 1].is_list()) { s.push('\n'); }
        }
        match b.kind {
            BlockKind::Bullet => s.push_str("    •  "),
            BlockKind::Numbered(n) => s.push_str(&format!("    {n}. ")),
            BlockKind::Quote => s.push_str("        "),
            _ => {}
        }
        starts.push(s.len());
        s.push_str(&b.text());
    }
    (s, starts, img, sig)
}

fn main() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    let doc = Doc::parse_html(&html);
    let states: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("corpus/composer/states.json")).unwrap()).unwrap();
    for (name, spec) in states.as_object().unwrap() {
        let overlay = doc.overlay_from_state(spec);
        let view = doc.view(&overlay);
        let (text, starts, png, sig) = plain(&view);
        let ui = Composer::new().unwrap();
        ui.set_body(text.clone().into());
        ui.set_signature(sig.into());
        if let Some(png) = png {
            let img = image::load_from_memory(&png).unwrap().to_rgba8();
            let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height());
            ui.set_pasted(slint::Image::from_rgba8(buf));
        }
        // 选区 / 光标：Slint 用 UTF-8 字节偏移
        match &overlay {
            editor_model::Overlay::Selection { start, end } => {
                ui.invoke_select((starts[start.block] + start.offset) as i32, (starts[end.block] + end.offset) as i32);
            }
            editor_model::Overlay::Ime { .. } => {
                // 输入法候选文字只能当普通文字插入（Slint 没有公开的接口模拟预编辑，下划线由平台输入法事件触发）。
                let c = view.caret.unwrap();
                let at = (starts[c.block] + c.offset) as i32;
                ui.invoke_select(at, at);
            }
        }
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(640, 700));
        let (w, h) = (640usize, 700usize);
        let mut buf = vec![Rgb8Pixel::default(); w * h];
        window.request_redraw();
        window.draw_if_needed(|r| { r.render(&mut buf, w); });
        let bottom = (ui.get_pane_bottom() + 16.0).ceil() as u32;
        let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let img = image::RgbImage::from_raw(w as u32, h as u32, bytes).unwrap();
        let crop = image::imageops::crop_imm(&img, 0, 0, w as u32, bottom.min(h as u32)).to_image();
        crop.save(root.join(format!("out/shots/composer/{name}/slint.png"))).unwrap();
        println!("{name}: {}x{}", crop.width(), crop.height());
        ui.hide().unwrap();
    }
}
