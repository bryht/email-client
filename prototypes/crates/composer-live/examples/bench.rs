//! 每次按键的耗时：不同缩放比例下，打字 40 个字符的平均 / P90。
use composer_live::{Input, LiveComposer};
use std::path::Path;
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("out/composer-template.html")).unwrap();
    let content = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    for scale in [1.0f32, 1.5, 2.0] {
        let (w, h) = ((672.0 * scale) as u32, (760.0 * scale) as u32);
        let mut c = LiveComposer::new(&template, &content, w, h, scale);
        let p = c.editor.doc.find("by Wednesday.").unwrap();
        c.editor.set_caret(editor_model::Pos { block: p.block, offset: p.offset + 13 }, false);
        c.refresh();
        c.render();
        let (mut lay, mut pai, mut tot) = (vec![], vec![], vec![]);
        for ch in " The quick brown fox jumps over the lazy".chars() {
            let t = std::time::Instant::now();
            c.handle(Input::Text(ch.to_string()));
            c.render();
            tot.push(t.elapsed().as_secs_f64() * 1000.0);
            lay.push(c.last.layout_us as f64 / 1000.0);
            pai.push(c.last.paint_us as f64 / 1000.0);
        }
        let avg = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len() as f64;
        tot.sort_by(f64::total_cmp);
        println!("scale {scale} ({w}x{h}): total avg {:.1} ms p90 {:.1} ms | layout {:.1} | paint {:.1}", avg(&tot), tot[tot.len() * 9 / 10], avg(&lay), avg(&pai));
    }
}
