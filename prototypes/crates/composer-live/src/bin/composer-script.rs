//! 写信框脚本测试：按 `corpus/composer/script.json` 逐步输入（打字、输入法组字与上屏、快捷键、
//! 选区、回车、退格、撤销），每步截图，并记录每次按键的耗时。Chromium 端用同一脚本
//! （`baseline/composer-script.mjs`），两边的截图与块结构由 `tools/compare_script.py` 对比。
//!
//! 另做两项自检：
//! 1. 命中往返：把光标放到每个字符边界，取光标矩形，再“点击”该处，检查换回的位置一致；
//! 2. 排版文字核对：每个块在 Blitz 排版结果中的文字与模型逐字节一致（偏移换算的前提）。

use composer_live::{Input, Key, LiveComposer, Mods, Rect};
use editor_model::{BlockKind, Pos};
use serde_json::{Value, json};
use std::path::Path;

const W: u32 = 672;
const H: u32 = 820;

fn key_of(name: &str) -> Key {
    match name {
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        s if s.chars().count() == 1 => Key::Char(s.chars().next().unwrap()),
        s => panic!("unknown key {s}"),
    }
}

fn blocks_json(c: &LiveComposer) -> Value {
    let view = c.editor.view();
    Value::Array(
        view.doc
            .blocks
            .iter()
            .map(|b| {
                let tag = match b.kind {
                    BlockKind::Paragraph | BlockKind::Signature => "p",
                    BlockKind::Div => "div",
                    BlockKind::Bullet => "ul>li",
                    BlockKind::Numbered(_) => "ol>li",
                    BlockKind::Quote => "blockquote",
                    BlockKind::Image { .. } => "img",
                };
                json!({ "tag": tag, "text": b.text() })
            })
            .collect(),
    )
}

fn stage_rect(c: &LiveComposer) -> Rect {
    // .stage 是 body 的第一个子元素，宽 640 + 2×16 内边距；高随内容。
    let r = c.composer_rect();
    Rect { x: 0.0, y: 0.0, w: 672.0, h: r.y + r.h + 16.0 + 1.0 }
}

fn save_stage(c: &mut LiveComposer, path: &Path) {
    let r = stage_rect(c);
    let (w, _) = c.size();
    let rgba = c.render().to_vec();
    let h = (r.h.ceil() as u32).min(H);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h {
        let s = (row * w * 4) as usize;
        out.extend_from_slice(&rgba[s..s + (w * 4) as usize]);
    }
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::save_buffer(path, &out, w, h, image::ColorType::Rgba8).unwrap();
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("out/composer-template.html")).unwrap();
    let content = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    let script: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(root.join("corpus/composer/script.json")).unwrap()).unwrap();
    let out_dir = root.join("out/script");

    let t = std::time::Instant::now();
    let mut c = LiveComposer::new(&template, &content, W, H, 1.0);
    let startup_ms = t.elapsed().as_secs_f64() * 1000.0;

    // ---- 自检 1：排版文字与模型一致 ----
    let view = c.editor.view();
    let mut text_mismatch = vec![];
    for (b, text) in c.layout_texts() {
        let model = view.doc.blocks[b].text();
        let model = if model.is_empty() { "\u{200B}".to_owned() } else { model };
        // 光标 span、图片在排版文字中是 U+FFFC 占位符。
        let text = text.replace('\u{FFFC}', "");
        let model = if matches!(view.doc.blocks[b].kind, BlockKind::Image { .. }) { String::new() } else { model };
        if text != model {
            text_mismatch.push(json!({ "block": b, "layout": text, "model": model }));
        }
    }

    // ---- 自检 2：命中往返 ----
    let (mut tried, mut ok, mut misses) = (0, 0, vec![]);
    let nblocks = c.editor.doc.blocks.len();
    for b in 0..nblocks {
        if matches!(c.editor.doc.blocks[b].kind, BlockKind::Image { .. }) {
            continue;
        }
        let text = c.editor.doc.blocks[b].text();
        for (o, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            let p = Pos { block: b, offset: o };
            c.editor.set_caret(p, false);
            c.refresh();
            let r = c.caret_rect().unwrap();
            // 点在光标竖线右侧 1px、竖线中部：应命中同一位置（下一个字符的前半）。
            let hit = c.hit_pos(r.x + 1.0, r.y + r.h / 2.0);
            tried += 1;
            if hit == Some(p) {
                ok += 1;
            } else {
                // 软换行处：行尾和下一行行首是同一个偏移，点击得到的行首也算对。
                misses.push(json!({ "block": b, "offset": o, "hit": hit.map(|h| [h.block, h.offset]), "char": text[o..].chars().next().map(String::from) }));
            }
        }
    }
    // 点在块之间的空白、行尾右侧、编辑区左侧内边距
    let mut gap_checks = vec![];
    for (label, x, y) in [("right of 'Hi Maya,'", 600.0, 0.0), ("left padding", 20.0, 0.0)] {
        c.editor.set_caret(Pos { block: 0, offset: 0 }, false);
        c.refresh();
        let r = c.caret_rect().unwrap();
        let hit = c.hit_pos(x, r.y + r.h / 2.0 + y);
        gap_checks.push(json!({ "case": label, "hit": hit.map(|h| [h.block, h.offset]) }));
    }

    // ---- 脚本 ----
    let mut c = LiveComposer::new(&template, &content, W, H, 1.0);
    let mut timings: Vec<Value> = vec![];
    let mut shots = serde_json::Map::new();
    let feed = |c: &mut LiveComposer, input: Input, label: &str, timings: &mut Vec<Value>| {
        let t = std::time::Instant::now();
        c.handle(input);
        c.render();
        let total = t.elapsed().as_micros();
        timings.push(json!({ "input": label, "model_us": c.last.model_us, "layout_us": c.last.layout_us, "paint_us": c.last.paint_us, "total_us": total }));
    };
    for step in &script {
        if let Some(name) = step["shot"].as_str() {
            save_stage(&mut c, &out_dir.join(name).join("blitz.png"));
            shots.insert(name.into(), json!({ "blocks": blocks_json(&c), "html": c.html() }));
            continue;
        }
        let text = step["text"].as_str().unwrap_or_default();
        match step["do"].as_str().unwrap() {
            "caret_after" | "select" => {
                let p = c.editor.doc.find(text).unwrap_or_else(|| panic!("not found: {text}"));
                let end = Pos { block: p.block, offset: p.offset + text.len() };
                if step["do"] == "select" {
                    c.editor.set_caret(p, false);
                    c.editor.set_caret(end, true);
                } else {
                    c.editor.set_caret(end, false);
                }
                c.refresh();
            }
            "type" => {
                for ch in text.chars() {
                    feed(&mut c, Input::Text(ch.to_string()), "type", &mut timings);
                }
            }
            "preedit" => feed(&mut c, Input::Preedit(text.into(), None), "preedit", &mut timings),
            "commit" => {
                feed(&mut c, Input::Preedit(String::new(), None), "preedit-clear", &mut timings);
                feed(&mut c, Input::Commit(text.into()), "commit", &mut timings);
            }
            "key" => {
                let mods = Mods { shift: step["shift"].as_bool().unwrap_or(false), ctrl: step["ctrl"].as_bool().unwrap_or(false) };
                let k = step["key"].as_str().unwrap();
                feed(&mut c, Input::Key(key_of(k), mods), &format!("key {k}"), &mut timings);
            }
            other => panic!("unknown step {other}"),
        }
    }

    // ---- 鼠标：点击、拖选、双击选词、工具栏 ----
    let mut c = LiveComposer::new(&template, &content, W, H, 1.0);
    let mut mouse = vec![];
    let rollout = c.editor.doc.find("rollout").unwrap();
    c.editor.set_caret(rollout, false);
    c.refresh();
    let r0 = c.caret_rect().unwrap();
    let plan = Pos { block: rollout.block, offset: rollout.offset + "rollout plan".len() };
    c.editor.set_caret(plan, false);
    c.refresh();
    let r1 = c.caret_rect().unwrap();
    c.editor.set_caret(Pos { block: 0, offset: 0 }, false);
    c.refresh();
    feed(&mut c, Input::MouseDown { x: r0.x + 1.0, y: r0.y + r0.h / 2.0, shift: false, clicks: 1 }, "mouse down", &mut timings);
    feed(&mut c, Input::MouseMove { x: r1.x - 1.0, y: r1.y + r1.h / 2.0 }, "mouse drag", &mut timings);
    feed(&mut c, Input::MouseUp, "mouse up", &mut timings);
    mouse.push(json!({ "case": "drag select 'rollout plan'", "selected": c.editor.selected_text() }));
    save_stage(&mut c, &out_dir.join("13-mouse-drag/blitz.png"));
    // 工具栏“下划线”按钮：位置取自页面里按钮元素
    let ul = c.tool_rect("underline").unwrap();
    feed(&mut c, Input::MouseDown { x: ul.x + ul.w / 2.0, y: ul.y + ul.h / 2.0, shift: false, clicks: 1 }, "toolbar click", &mut timings);
    feed(&mut c, Input::MouseUp, "mouse up", &mut timings);
    mouse.push(json!({ "case": "toolbar underline on selection", "html_has": c.html().contains("<u><b>rollout plan</b></u>") || c.html().contains("<b><u>rollout plan</u></b>") }));
    save_stage(&mut c, &out_dir.join("14-toolbar-underline/blitz.png"));
    let staging = c.editor.doc.find("staging").unwrap();
    c.editor.set_caret(Pos { block: staging.block, offset: staging.offset + 3 }, false);
    c.refresh();
    let r = c.caret_rect().unwrap();
    feed(&mut c, Input::MouseDown { x: r.x, y: r.y + r.h / 2.0, shift: false, clicks: 2 }, "double click", &mut timings);
    mouse.push(json!({ "case": "double-click word 'staging'", "selected": c.editor.selected_text() }));
    // 点在两个块之间的外边距上
    let b1 = c.editor.doc.find("Thanks for").unwrap();
    c.editor.set_caret(b1, false);
    c.refresh();
    let r = c.caret_rect().unwrap();
    feed(&mut c, Input::MouseDown { x: r.x + 40.0, y: r.y - 6.0, shift: false, clicks: 1 }, "click in margin", &mut timings);
    mouse.push(json!({ "case": "click in the gap above 'Thanks for'", "caret": [c.editor.focus.block, c.editor.focus.offset] }));
    // 中文：点在“王磊”的“磊”字右半
    let wl = c.editor.doc.find("王磊").unwrap();
    let lei = Pos { block: wl.block, offset: wl.offset + "王".len() };
    c.editor.set_caret(lei, false);
    c.refresh();
    let r = c.caret_rect().unwrap();
    feed(&mut c, Input::MouseDown { x: r.x + 10.0, y: r.y + r.h / 2.0, shift: false, clicks: 1 }, "click cjk", &mut timings);
    mouse.push(json!({ "case": "click right half of 磊", "caret_after_lei": c.editor.focus == Pos { block: lei.block, offset: lei.offset + "磊".len() } }));

    // ---- 统计 ----
    let mut totals: Vec<u128> = timings.iter().map(|t| t["total_us"].as_u64().unwrap() as u128).collect();
    totals.sort();
    let pct = |p: f64| totals[((totals.len() - 1) as f64 * p) as usize] as f64 / 1000.0;
    let avg = |k: &str| timings.iter().map(|t| t[k].as_u64().unwrap()).sum::<u64>() as f64 / timings.len() as f64 / 1000.0;
    let report = json!({
        "startup_ms": startup_ms,
        "layout_text_mismatch": text_mismatch,
        "hit_roundtrip": { "tried": tried, "ok": ok, "misses": misses },
        "gap_checks": gap_checks,
        "mouse": mouse,
        "latency_ms": {
            "inputs": timings.len(), "p50": pct(0.5), "p90": pct(0.9), "max": pct(1.0),
            "avg_model": avg("model_us"), "avg_layout": avg("layout_us"), "avg_paint": avg("paint_us"),
        },
        "shots": shots,
        "timings": timings,
    });
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("blitz.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    let mut summary = report.clone();
    summary.as_object_mut().unwrap().remove("timings");
    summary.as_object_mut().unwrap().remove("shots");
    println!("{}", serde_json::to_string_pretty(&summary).unwrap());
}
