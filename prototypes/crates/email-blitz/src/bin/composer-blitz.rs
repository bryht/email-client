//! 方案 A 的写信框：文档模型由 Rust 保存，每次变化后生成 HTML（选区、输入法候选文字、光标都是带类名的 span），
//! 交给 Blitz 按应用原样的 style.css 排版绘制。对应 Dioxus Native 中用 rsx 渲染编辑器模型的做法。
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("out/composer-template.html")).unwrap();
    let html = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    let doc = editor_model::Doc::parse_html(&html);
    let states: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("corpus/composer/states.json")).unwrap()).unwrap();
    for (name, spec) in states.as_object().unwrap() {
        let view = doc.view(&doc.overlay_from_state(spec));
        let page = template.replace("{{CONTENT}}", &editor_model::view_to_html(&view));
        let t = std::time::Instant::now();
        let r = email_blitz::render_html(&page, 640, 300);
        email_blitz::save_png(&r, &root.join(format!("out/shots/composer/{name}/blitz.png")));
        println!("{name}: {}x{} in {:?}", r.width, r.height, t.elapsed());
    }
}
