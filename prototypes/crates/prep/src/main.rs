//! 用桌面应用的 `html.rs`（原样引用，不复制）清洗 `corpus/email/*.html`，
//! 把 `cid:` 图片换成 `data:` 地址，包装成应用放进 sandbox iframe 的那份文档，写到 `out/docs/`。
//! 所有渲染器（Chromium 基准和各纯 Rust 方案）读同一份文档，保证对比公平。

#[allow(dead_code)]
#[path = "../../../../crates/desktop/src/html.rs"]
mod html;

#[allow(dead_code)]
mod newmsg {
    pub const MAILTO_SCHEME: &str = "letterdesk-mailto:";
}

use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let assets = root.join("corpus/assets");
    let images: Vec<mail_core::InlineImage> = std::fs::read_dir(&assets)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "png"))
        .map(|p| mail_core::InlineImage {
            content_id: p.file_name().unwrap().to_string_lossy().into_owned(),
            content_type: "image/png".into(),
            data: std::fs::read(&p).unwrap(),
        })
        .collect();
    let out = root.join("out/docs");
    std::fs::create_dir_all(&out).unwrap();
    let mut names: Vec<_> = std::fs::read_dir(root.join("corpus/email"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        let raw = std::fs::read_to_string(&path).unwrap();
        // 与应用相同：默认不加载远程图片，内嵌图片换成 data: 地址。
        let doc = html::email_srcdoc(&raw, false, Some(&images));
        let name = path.file_name().unwrap();
        std::fs::write(out.join(name), doc).unwrap();
        println!("{}", name.to_string_lossy());
    }
    composer_page(&root);
}

/// 写信框页面：应用的 style.css 和草稿内容内联进同一个文件，Chromium 和 Blitz 都直接读它。
fn composer_page(root: &Path) {
    let dir = root.join("corpus/composer");
    let css = std::fs::read_to_string(root.join("../crates/desktop/src/style.css")).unwrap();
    let content = std::fs::read_to_string(dir.join("content.html")).unwrap();
    let png = std::fs::read(dir.join("pasted.png")).unwrap();
    let content = content.replace("pasted.png", &mail_core::inline::data_uri("image/png", &png));
    // 草稿经过应用自己的写信框清洗，保证内容是真实写信框里能出现的。
    let content = html::clean_composer_html(&content);
    let template = std::fs::read_to_string(dir.join("page.html"))
        .unwrap()
        .replace("<link rel=\"stylesheet\" href=\"style.css\">", &format!("<style>{css}</style>"));
    // 非浏览器方案自己画选区、输入法候选文字和光标时用的样式（模板里保留 {{CONTENT}} 占位）。
    std::fs::write(root.join("out/composer-template.html"), template.replace("</head>", EDIT_MARKS_CSS)).unwrap();
    let page = template.replace("{{CONTENT}}", &content);
    std::fs::write(root.join("out/composer-page.html"), page).unwrap();
    std::fs::write(root.join("out/composer-content.html"), content).unwrap();
    println!("composer-page.html");
}

const EDIT_MARKS_CSS: &str = "<style>\
.ld-sel { background: rgb(31 91 63 / 22%); }\
.ld-preedit { text-decoration: underline; }\
.ld-caret { display: inline-block; width: 1px; height: 1.1em; margin-right: -1px; background: var(--text); vertical-align: text-bottom; }\
</style></head>";
