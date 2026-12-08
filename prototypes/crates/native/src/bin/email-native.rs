//! 方案 B：阅读模式渲染 out/docs 下的来信，写到 out/shots/email/<名称>/native.png。
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut names: Vec<_> = std::fs::read_dir(root.join("out/docs")).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    let mut cx = native::Ctx::default();
    for path in names {
        let html = std::fs::read_to_string(&path).unwrap();
        let t = std::time::Instant::now();
        let (dl, h) = native::reader::build(&mut cx, &html, 680.0);
        let px = dl.render(680, h, native::rgb(0xffffff));
        let stem = path.file_stem().unwrap().to_string_lossy();
        native::save_png(&root.join(format!("out/shots/email/{stem}/native.png")), &px, 680, h);
        println!("{stem}: 680x{h} in {:?}", t.elapsed());
    }
}
