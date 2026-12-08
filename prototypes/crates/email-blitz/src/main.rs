//! 用 Blitz 渲染 out/docs 下的每封来信，写到 out/shots/email/<名称>/blitz.png。
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut names: Vec<_> = std::fs::read_dir(root.join("out/docs")).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for path in names {
        let html = std::fs::read_to_string(&path).unwrap();
        let t = std::time::Instant::now();
        let r = email_blitz::render_html(&html, 680, 400);
        let stem = path.file_stem().unwrap().to_string_lossy();
        email_blitz::save_png(&r, &root.join(format!("out/shots/email/{stem}/blitz.png")));
        println!("{stem}: {}x{} in {:?}", r.width, r.height, t.elapsed());
    }
}
