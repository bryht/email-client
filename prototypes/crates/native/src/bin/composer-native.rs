//! 方案 B：自绘写信框，写到 out/shots/composer/<状态>/native.png。
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let html = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    let doc = editor_model::Doc::parse_html(&html);
    let states: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("corpus/composer/states.json")).unwrap()).unwrap();
    let mut cx = native::Ctx::default();
    for (name, spec) in states.as_object().unwrap() {
        let view = doc.view(&doc.overlay_from_state(spec));
        let t = std::time::Instant::now();
        let (dl, h) = native::composer::build(&mut cx, &view);
        let px = dl.render(640, h, native::rgb(0xfaf9f6));
        native::save_png(&root.join(format!("out/shots/composer/{name}/native.png")), &px, 640, h);
        println!("{name}: 640x{h} in {:?}", t.elapsed());
    }
}
