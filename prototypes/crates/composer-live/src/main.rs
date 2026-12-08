//! 可交互的 Blitz 写信框窗口：winit 事件循环 + softbuffer 显示 + Blitz 排版绘制。
//!
//! 运行：`cargo run --release -p composer-live`（先 `cargo run -p prep` 生成页面）。
//! - 打字、中文输入法（组字下划线、候选窗跟随光标）、方向键 / Shift 选择、Ctrl+←→ 按词移动；
//! - Home/End（视觉行）、Ctrl+Home/End、回车分段、退格 / Delete（Ctrl 按词）；
//! - Ctrl+B/I/U、Ctrl+Z/Y、Ctrl+A、Ctrl+C/X/V（纯文本，系统剪贴板）；
//! - 鼠标点击、拖选、Shift+点击、双击选词、三击选段；工具栏按钮；
//! - F12 把当前画面存到 out/live/；F2 打印当前 HTML；每次输入在终端打印各阶段耗时。

use composer_live::{Input, Key, LiveComposer, Mods};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

struct App {
    root: PathBuf,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    composer: Option<LiveComposer>,
    mods: ModifiersState,
    cursor: (f32, f32),
    last_click: (Instant, f32, f32, u32),
    clipboard: Option<arboard::Clipboard>,
    shots: u32,
    input_at: Option<(Instant, String)>,
}

impl App {
    fn feed(&mut self, input: Input) {
        let Some(c) = self.composer.as_mut() else { return };
        let label = format!("{input:?}");
        let t = Instant::now();
        // 粘贴走系统剪贴板
        if let Input::Key(Key::Char('v'), m) = &input
            && m.ctrl
            && let Some(cb) = self.clipboard.as_mut()
            && let Ok(text) = cb.get_text()
        {
            c.clipboard = text;
        }
        let copy = matches!(&input, Input::Key(Key::Char('c' | 'x'), m) if m.ctrl);
        if c.handle(input) {
            self.input_at = Some((t, label.chars().take(40).collect()));
            self.window.as_ref().unwrap().request_redraw();
        }
        if copy && let Some(cb) = self.clipboard.as_mut() {
            let _ = cb.set_text(c.clipboard.clone());
        }
    }

    fn redraw(&mut self) {
        let (Some(window), Some(surface), Some(c)) = (self.window.as_ref(), self.surface.as_mut(), self.composer.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        c.resize(size.width, size.height, window.scale_factor() as f32);
        let (w, h) = c.size();
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else { return };
        surface.resize(nw, nh).unwrap();
        let rgba = c.render();
        let mut buf = surface.buffer_mut().unwrap();
        for (dst, px) in buf.iter_mut().zip(rgba.chunks_exact(4)) {
            *dst = (px[0] as u32) << 16 | (px[1] as u32) << 8 | px[2] as u32;
        }
        window.pre_present_notify();
        buf.present().unwrap();
        // 输入法候选窗跟随光标（物理像素）
        if let Some(r) = c.caret_rect() {
            let s = c.scale();
            window.set_ime_cursor_area(
                PhysicalPosition::new((r.x * s) as i32, (r.y * s) as i32),
                PhysicalSize::new((r.w * s).max(1.0) as u32, (r.h * s) as u32),
            );
        }
        if let Some((t, label)) = self.input_at.take() {
            let l = c.last;
            eprintln!(
                "{:>6.1} ms  (model {:.1} · layout {:.1} · paint {:.1})  {label}",
                t.elapsed().as_secs_f64() * 1000.0,
                l.model_us as f64 / 1000.0,
                l.layout_us as f64 / 1000.0,
                l.paint_us as f64 / 1000.0
            );
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes().with_title("Blitz 写信框原型").with_inner_size(LogicalSize::new(672.0, 760.0));
        let window = Rc::new(event_loop.create_window(attrs).unwrap());
        window.set_ime_allowed(true);
        let template = std::fs::read_to_string(self.root.join("out/composer-template.html")).expect("先运行 cargo run -p prep");
        let content = std::fs::read_to_string(self.root.join("out/composer-content.html")).unwrap();
        let size = window.inner_size();
        let t = Instant::now();
        self.composer = Some(LiveComposer::new(&template, &content, size.width, size.height, window.scale_factor() as f32));
        eprintln!("startup {:.1} ms (scale {})", t.elapsed().as_secs_f64() * 1000.0, window.scale_factor());
        let context = softbuffer::Context::new(window.clone()).unwrap();
        self.surface = Some(softbuffer::Surface::new(&context, window.clone()).unwrap());
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.window.as_ref().unwrap().request_redraw(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, cursor) => self.feed(Input::Preedit(text, cursor.map(|c| c.1))),
                Ime::Commit(text) => self.feed(Input::Commit(text)),
                Ime::Disabled => self.feed(Input::Preedit(String::new(), None)),
                Ime::Enabled => {}
            },
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                // 组字过程中的按键归输入法处理
                if self.composer.as_ref().is_some_and(|c| c.editor.preedit.is_some()) {
                    return;
                }
                let mods = Mods { shift: self.mods.shift_key(), ctrl: self.mods.control_key() || self.mods.super_key() };
                let key = match &event.logical_key {
                    WKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
                    WKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
                    WKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
                    WKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
                    WKey::Named(NamedKey::Home) => Some(Key::Home),
                    WKey::Named(NamedKey::End) => Some(Key::End),
                    WKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
                    WKey::Named(NamedKey::Delete) => Some(Key::Delete),
                    WKey::Named(NamedKey::Enter) => Some(Key::Enter),
                    WKey::Named(NamedKey::F12) => {
                        self.shots += 1;
                        let p = self.root.join(format!("out/live/frame-{:02}.png", self.shots));
                        self.composer.as_mut().unwrap().save_png(&p);
                        eprintln!("saved {}", p.display());
                        return;
                    }
                    WKey::Named(NamedKey::F2) => {
                        eprintln!("{}", self.composer.as_ref().unwrap().html());
                        return;
                    }
                    WKey::Character(s) if mods.ctrl => s.chars().next().map(|c| Key::Char(c.to_ascii_lowercase())),
                    _ => None,
                };
                match key {
                    Some(k) => self.feed(Input::Key(k, mods)),
                    None if !mods.ctrl => {
                        if let Some(text) = event.text {
                            self.feed(Input::Text(text.to_string()));
                        }
                    }
                    None => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32 / scale, position.y as f32 / scale);
                self.cursor = (x, y);
                if let (Some(c), Some(w)) = (self.composer.as_ref(), self.window.as_ref()) {
                    w.set_cursor(if c.over_text(x, y) { CursorIcon::Text } else { CursorIcon::Default });
                }
                self.feed(Input::MouseMove { x, y });
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let (x, y) = self.cursor;
                if state == ElementState::Pressed {
                    let (t, lx, ly, n) = self.last_click;
                    let n = if t.elapsed() < Duration::from_millis(450) && (x - lx).abs() < 4.0 && (y - ly).abs() < 4.0 { n + 1 } else { 1 };
                    self.last_click = (Instant::now(), x, y, n);
                    self.feed(Input::MouseDown { x, y, shift: self.mods.shift_key(), clicks: n });
                } else {
                    self.feed(Input::MouseUp);
                }
            }
            _ => {}
        }
    }
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let event_loop = EventLoop::new().unwrap();
    let mut app = App {
        root,
        window: None,
        surface: None,
        composer: None,
        mods: ModifiersState::empty(),
        cursor: (0.0, 0.0),
        last_click: (Instant::now() - Duration::from_secs(10), 0.0, 0.0, 0),
        clipboard: arboard::Clipboard::new().ok(),
        shots: 0,
        input_at: None,
    };
    event_loop.run_app(&mut app).unwrap();
}
