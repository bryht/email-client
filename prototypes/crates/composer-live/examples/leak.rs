use composer_live::{Input, LiveComposer};
use std::path::Path;
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = std::fs::read_to_string(root.join("out/composer-template.html")).unwrap();
    let mut content = std::fs::read_to_string(root.join("out/composer-content.html")).unwrap();
    if std::env::var("NOIMG").is_ok() { let s = content.find("<p><img").unwrap(); let e = s + content[s..].find("</p>").unwrap() + 4; content.replace_range(s..e, ""); }
    let mut c = LiveComposer::new(&template, &content, 672, 760, 1.0);
    let (mut lay, mut pai) = (0.0, 0.0);
    for i in 1..=400 {
        c.handle(Input::Text("x".into()));
        c.render();
        lay += c.last.layout_us as f64 / 1000.0; pai += c.last.paint_us as f64 / 1000.0;
        if i % 50 == 0 { println!("{i}: layout {:.2} paint {:.2} nodes {}", lay / 50.0, pai / 50.0, c.node_count()); lay = 0.0; pai = 0.0; }
    }
}
