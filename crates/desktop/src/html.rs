//! HTML 处理：来信正文的隔离显示，以及写信框内容的清洗与转换。
//!
//! 来信显示有三层防护：
//! 1. 用 ammonia 清洗（去掉脚本、事件属性、表单、嵌入框架、`javascript:` 链接等）；
//! 2. 包装成独立文档并注入严格的 CSP（禁止脚本、限制图片来源、禁止表单提交）；
//! 3. 放进不带任何许可的 `sandbox` iframe（不能运行脚本，来源不透明，碰不到应用接口）。

use std::borrow::Cow;
use std::collections::HashSet;

/// 清洗来信 HTML。保留排版所需的表格、内联样式和 `<style>`，去掉一切可执行内容。
pub fn sanitize_email(html: &str) -> String {
    let mut b = ammonia::Builder::default();
    b.rm_clean_content_tags(&["style"])
        .add_tags(&["style", "font", "center", "span", "div"])
        .add_generic_attributes(&[
            "style",
            "align",
            "valign",
            "width",
            "height",
            "bgcolor",
            "border",
            "cellpadding",
            "cellspacing",
            "color",
            "face",
            "size",
            "class",
        ])
        .add_tag_attributes("img", &["src", "alt", "width", "height"])
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid", "data"]))
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(|element, attribute, value| {
            // data: 只允许用于图片，不允许作为链接。
            if element == "a" && attribute == "href" && value.trim_start().starts_with("data:") {
                return None;
            }
            // 协议检查先于这里执行，来信不能自己写出应用的协议。mailto: 改写后由应用打开新邮件。
            if element == "a"
                && attribute == "href"
                && let Some(rest) = value
                    .trim_start()
                    .get(..7)
                    .filter(|p| p.eq_ignore_ascii_case("mailto:"))
                    .map(|_| &value.trim_start()[7..])
            {
                return Some(Cow::Owned(format!(
                    "{}{rest}",
                    crate::newmsg::MAILTO_SCHEME
                )));
            }
            Some(Cow::Borrowed(value))
        });
    b.clean(html).to_string()
}

/// 正文是否自己指定了文字或背景颜色（内联样式、`bgcolor`、`<font color>` 或 `<style>` 中的规则）。
/// 输入是 ammonia 的输出：文字里的 `<` 都已转义，属性值一律用双引号且其中的双引号已转义。
fn sets_own_colors(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let colorful = |s: &str| s.contains("color") || s.contains("background");
    let mut rest = lower.as_str();
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let mut quoted = false;
        let end = rest
            .char_indices()
            .find(|&(_, c)| {
                if c == '"' {
                    quoted = !quoted;
                }
                c == '>' && !quoted
            })
            .map_or(rest.len(), |(i, _)| i);
        let tag = &rest[..end];
        rest = &rest[end..];
        if tag_name(tag) == "style" && !tag.starts_with('/') {
            let css_end = rest.find("</style").unwrap_or(rest.len());
            if colorful(&rest[..css_end]) {
                return true;
            }
            rest = &rest[css_end..];
            continue;
        }
        if [" bgcolor=\"", " color=\"", " background=\""]
            .iter()
            .any(|a| tag.contains(a))
        {
            return true;
        }
        if let Some(style) = tag.split(" style=\"").nth(1)
            && colorful(style.split('"').next().unwrap_or(""))
        {
            return true;
        }
    }
    false
}

/// 正文的配色方式，由 [`wrap_email_document`] 按正文内容选定，随系统（也就是应用）的深浅色切换。
fn email_theme_css(body_html: &str) -> &'static str {
    // 没有自带颜色的邮件，以及自己写了深色样式的邮件：直接用应用的配色，背景透明，与所在卡片一致。
    const NATIVE: &str = ":root{color-scheme:light dark}@media (prefers-color-scheme: dark){body{color:#e5e8e6}\
a{color:#8ab4f8}a:visited{color:#c58af9}}";
    // 自带颜色的邮件按白底设计：浅色时照原样显示在白底上；
    // 深色时把整体反色（色相转回原样），图片再反回来，所以图片颜色不变，只是对比度稍有降低。
    // 背景是反色后的白色（#1a1a1a），正文铺满整个框，页面背景也设成同一颜色。
    const DESIGNED: &str = ":root{color-scheme:light}html{background:#fff}body{background:#fff;min-height:100vh}\
@media (prefers-color-scheme: dark){html{background:#1a1a1a}\
body{filter:invert(1) hue-rotate(180deg) contrast(.8)}\
img{filter:invert(1) hue-rotate(180deg) contrast(1.25)}}";
    let lower = body_html.to_ascii_lowercase();
    if lower.contains("prefers-color-scheme") || !sets_own_colors(body_html) {
        NATIVE
    } else {
        DESIGNED
    }
}

/// 把（已清洗的）正文包装成 iframe 的 `srcdoc` 文档，并注入 CSP。
/// `allow_remote_images` 为假时只允许内嵌图片（`cid:`、`data:`）。
///
/// 这里不能设 `overscroll-behavior`：正文滚到头后，滚动要继续传给外层的邮件列表。
/// 应用外层的各个面板另行设了 `contain`，所以不会再传到整个页面。
pub fn wrap_email_document(body_html: &str, allow_remote_images: bool) -> String {
    let img_src = if allow_remote_images {
        "data: cid: https: http:"
    } else {
        "data: cid:"
    };
    let theme = email_theme_css(body_html);
    // Blitz 忽略表格的 HTML border 属性，也不绘制折叠边框。
    // 原生阅读框的高度随正文内容变化：正文自己的高度不能跟着框走（`height:100%`、`min-height:100vh`），
    // 否则量到的总是框当前的高度，框只会变高、不会变矮。
    let table_borders = if crate::platform::WEBVIEW {
        ""
    } else {
        r#"html, body { height:auto !important; min-height:0 !important }
        :where(table[border]:not([border="0"])) { border:1px solid #8a928c; border-collapse:separate !important; border-spacing:0 }
        :where(table[border]:not([border="0"]) > :is(thead,tbody,tfoot) > tr > :is(td,th)) { border:1px solid #8a928c }
        .parley-image-alt { display:inline-block; max-width:100%; padding:1px 6px; border:1px dashed #b7bdb8;
          border-radius:3px; color:#5f6661; font-size:.9em; line-height:1.4; vertical-align:middle }"#
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src {img_src}; \
style-src 'unsafe-inline'; font-src data:; form-action 'none'; base-uri 'none'\">\
<base target=\"_self\">\
<style>html{{margin:0}}\
body{{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;padding:16px;\
box-sizing:border-box;color:#1f2328;line-height:1.5;word-wrap:break-word}}\
img{{max-width:100%;height:auto}}{theme}{table_borders}</style>\
</head><body>{body_html}</body></html>"
    )
}

/// 清洗并包装来信，得到可以放进 sandbox iframe 的 `srcdoc`。`images` 是正文用 `cid:` 引用的内嵌图片。
pub fn email_srcdoc(
    html: &str,
    allow_remote_images: bool,
    images: Option<&[mail_core::InlineImage]>,
) -> String {
    wrap_email_document(
        &with_inline_images(&sanitize_email(html), images),
        allow_remote_images,
    )
}

/// 把（已清洗的）正文中的 `cid:` 图片换成内嵌的 `data:` 地址。在清洗之后替换，免得每次渲染都清洗大段图片数据。
pub fn with_inline_images<'a>(
    clean_html: &'a str,
    images: Option<&[mail_core::InlineImage]>,
) -> Cow<'a, str> {
    match images {
        Some(images) if !images.is_empty() => {
            Cow::Owned(mail_core::inline::embed_inline_images(clean_html, images))
        }
        _ => Cow::Borrowed(clean_html),
    }
}

/// 写信框只保留简单格式：段落、换行、粗体、斜体、下划线、列表、引用、链接，
/// 以及粘贴进来的图片（只限内嵌的 `data:image/…` 图片，发信时作为内嵌部分随邮件发出）。
pub fn clean_composer_html(html: &str) -> String {
    let mut b = ammonia::Builder::empty();
    b.add_tags(&[
        "p",
        "div",
        "br",
        "b",
        "strong",
        "i",
        "em",
        "u",
        "ul",
        "ol",
        "li",
        "a",
        "blockquote",
        "img",
    ])
    .add_clean_content_tags(&["script", "style"])
    .add_allowed_classes("p", &["parley-signature", "letterdesk-signature"])
    .add_tag_attributes("a", &["href"])
    .add_tag_attributes("img", &["src", "alt"])
    .url_schemes(HashSet::from(["http", "https", "mailto", "data"]))
    .link_rel(Some("noopener noreferrer"))
    .attribute_filter(|element, attribute, value| match (element, attribute) {
        // 图片只保留内嵌的 data: 图片：远程图片发出去会被对方客户端拦下，也会让写信框自己去加载。
        ("img", "src") => mail_core::inline::decode_data_url(value)
            .is_some()
            .then_some(Cow::Borrowed(value)),
        // data: 只用于图片，不能作为链接。
        ("a", "href")
            if value
                .trim_start()
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:")) =>
        {
            None
        }
        _ => Some(Cow::Borrowed(value)),
    });
    drop_empty_images(&b.clean(html).to_string())
}

/// 去掉清洗后没有 `src` 的 `<img>`（原来是远程图片或无效的 data: 地址）。
/// 输入是 ammonia 的输出：属性值一律用双引号，其中的 `>` 已转义。
fn drop_empty_images(html: &str) -> String {
    if !html.contains("<img") {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<img") {
        let end = rest[start..]
            .find('>')
            .map_or(rest.len(), |e| start + e + 1);
        out.push_str(&rest[..start]);
        let tag = &rest[start..end];
        if tag.contains(" src=\"") {
            out.push_str(tag);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// 写信框正文（不含落款）里有没有内容：文字或图片。
pub fn has_body(html: &str) -> bool {
    let body = split_signature(html).0;
    !html_to_text(body).trim().is_empty() || body.contains("<img")
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 纯文本（如 AI 草稿）转为写信框 HTML：空行分段，段内换行用 `<br>`。
pub fn text_to_html(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    normalized
        .split("\n\n")
        .map(|p| p.trim_matches('\n'))
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            let lines: Vec<String> = p.split('\n').map(escape).collect();
            format!("<p>{}</p>", lines.join("<br>"))
        })
        .collect()
}

/// 签名是可编辑的普通段落。只保留这个类名，方便改写时原样留下落款。
const SIGNATURE_START: &str = "<p class=\"parley-signature\">";
/// 改名前（Letterdesk）保存的草稿中签名段的写法。
const LEGACY_SIGNATURE_START: &str = "<p class=\"letterdesk-signature\">";

pub fn signature_html(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    let lines: Vec<_> = value.lines().map(escape).collect();
    clean_composer_html(&format!("{SIGNATURE_START}{}</p>", lines.join("<br>")))
}

/// 返回正文与末尾的签名段。用户删除签名后不会在发送或恢复时再次补上。
pub fn split_signature(html: &str) -> (&str, &str) {
    for start in [SIGNATURE_START, LEGACY_SIGNATURE_START] {
        if let Some((body, tail)) = html.rsplit_once(start)
            && tail
                .strip_suffix("</p>")
                .is_some_and(|inside| !inside.contains("</p>"))
        {
            return (body, &html[body.len()..]);
        }
    }
    (html, "")
}

pub fn signed_body(body: &str, signature: &str) -> String {
    if !signature.is_empty() && body.is_empty() {
        format!("<p><br></p>{signature}")
    } else {
        format!("{body}{signature}")
    }
}

/// 模型偶尔会自行落款。只移除末尾单独成行、与当前完整签名相同的文本。
pub fn without_generated_signature<'a>(generated: &'a str, signature: &str) -> &'a str {
    if !signature.is_empty() {
        let footer = html_to_text(signature);
        let text = generated.trim_end();
        if let Some(prefix) = text.strip_suffix(footer.trim())
            && (prefix.is_empty() || prefix.ends_with('\n'))
        {
            return prefix.trim_end();
        }
    }
    generated
}

/// 配置的落款本身不算已撰写正文；用户手改了落款则正常保存草稿。
pub fn empty_signed_body(html: &str, signature: &str) -> bool {
    let (body, footer) = split_signature(html);
    (footer.is_empty() || footer == signature)
        && html_to_text(body).trim().is_empty()
        && !body.contains("<img")
}

pub(crate) fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 写信框 HTML（已清洗）转为纯文本，作为发信时 `text/plain` 部分。
/// 段落之间空一行，列表项以 `- ` 或 `1. ` 开头，链接文字后附上地址。
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    // 列表栈：None 为无序列表，Some(n) 为有序列表的下一个编号。
    let mut lists: Vec<Option<usize>> = Vec::new();
    let mut link: Option<String> = None;
    let mut rest = html;

    let ensure_blank_line = |out: &mut String| {
        if out.is_empty() {
            return;
        }
        while !out.ends_with("\n\n") {
            out.push('\n');
        }
    };
    let ensure_newline = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };

    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>').map(|i| i + 1).unwrap_or(stripped.len());
            let tag = &stripped[..end.saturating_sub(1)];
            rest = &stripped[end..];
            let closing = tag.starts_with('/');
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            match (name.as_str(), closing) {
                ("br", _) => out.push('\n'),
                ("p" | "div" | "blockquote", false) => {
                    if lists.is_empty() {
                        ensure_blank_line(&mut out)
                    } else {
                        ensure_newline(&mut out)
                    }
                }
                ("p" | "div" | "blockquote", true) => ensure_newline(&mut out),
                ("ul" | "ol", false) => {
                    // 顶层列表自成一段；嵌套列表紧接上一行。
                    if lists.is_empty() {
                        ensure_blank_line(&mut out)
                    } else {
                        ensure_newline(&mut out)
                    }
                    lists.push(if name == "ol" { Some(1) } else { None });
                }
                ("ul" | "ol", true) => {
                    lists.pop();
                    ensure_newline(&mut out);
                }
                ("li", false) => {
                    ensure_newline(&mut out);
                    let depth = lists.len().saturating_sub(1);
                    out.push_str(&"  ".repeat(depth));
                    match lists.last_mut() {
                        Some(Some(n)) => {
                            out.push_str(&format!("{n}. "));
                            *n += 1;
                        }
                        _ => out.push_str("- "),
                    }
                }
                ("a", false) => {
                    link = tag
                        .split("href=\"")
                        .nth(1)
                        .and_then(|h| h.split('"').next())
                        .map(decode_entities);
                }
                ("a", true) => {
                    if let Some(href) = link.take() {
                        let shown = href.trim_start_matches("mailto:");
                        if !out.ends_with(shown) {
                            out.push_str(&format!(" <{href}>"));
                        }
                    }
                }
                _ => {}
            }
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = decode_entities(&rest[..end]).replace(['\n', '\r'], " ");
            out.push_str(&text);
            rest = &rest[end..];
        }
    }
    out.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

const BLOCK_TAGS: [&str; 5] = ["p", "div", "ul", "ol", "blockquote"];

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('<')
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// 把（已清洗的）写信框 HTML 拆成顶层块：段落、列表、引用；顶层的零散文字也算一块。
pub fn split_blocks(html: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut rest = html;
    let flush = |current: &mut String, blocks: &mut Vec<String>| {
        if !current.trim().is_empty() {
            blocks.push(std::mem::take(current));
        } else {
            current.clear();
        }
    };
    while !rest.is_empty() {
        if rest.starts_with('<') {
            let end = rest.find('>').map(|i| i + 1).unwrap_or(rest.len());
            let tag = &rest[..end];
            rest = &rest[end..];
            let name = tag_name(tag);
            let is_block = BLOCK_TAGS.contains(&name.as_str());
            let closing = tag.starts_with("</");
            if is_block && !closing {
                if depth == 0 {
                    flush(&mut current, &mut blocks);
                }
                depth += 1;
                current.push_str(tag);
            } else if is_block && closing {
                current.push_str(tag);
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    flush(&mut current, &mut blocks);
                }
            } else {
                current.push_str(tag);
            }
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            current.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    flush(&mut current, &mut blocks);
    blocks
}

/// 块中的 `<img …>` 标签（输入是清洗后的写信框 HTML）。
fn image_tags(html: &str) -> Vec<&str> {
    let mut tags = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<img") {
        let end = rest[start..]
            .find('>')
            .map_or(rest.len(), |e| start + e + 1);
        tags.push(&rest[start..end]);
        rest = &rest[end..];
    }
    tags
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 采用改写结果时尽量保留格式：把改写后的纯文本按段落与原有的块对齐，
/// 文字没变的段落沿用原来的 HTML（粗体、列表、链接都保留），变了的段落按纯文本重建。
pub fn merge_formatting(old_html: &str, new_text: &str) -> String {
    // 只有图片的块没有文字，用一个不会出现在改写结果里的键占位，好让它留在原来的位置。
    let old: Vec<(String, String)> = split_blocks(old_html)
        .into_iter()
        .enumerate()
        .map(|(i, b)| match collapse_ws(&html_to_text(&b)) {
            t if t.is_empty() && b.contains("<img") => (format!("\u{0}image {i}"), b),
            t => (t, b),
        })
        .filter(|(t, _)| !t.is_empty())
        .collect();
    // 改写后不再沿用的块里的图片：放到改写后的段落之后，不随文字一起丢掉。
    let keep_images = |out: &mut String, range: std::ops::Range<usize>| {
        let images: String = old[range].iter().flat_map(|(_, b)| image_tags(b)).collect();
        if !images.is_empty() {
            out.push_str(&format!("<p>{images}</p>"));
        }
    };
    let new_paras: Vec<String> = new_text
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(|p| p.trim_matches('\n').trim_end().to_string())
        .filter(|p| !p.trim().is_empty())
        .collect();
    let old_texts: Vec<String> = old.iter().map(|(t, _)| t.clone()).collect();
    let new_texts: Vec<String> = new_paras.iter().map(|p| collapse_ws(p)).collect();

    let mut out = String::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &old_texts, &new_texts) {
        let (tag, old_range, new_range) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => {
                for i in old_range {
                    out.push_str(&old[i].1);
                }
            }
            similar::DiffTag::Delete => keep_images(&mut out, old_range),
            similar::DiffTag::Insert | similar::DiffTag::Replace => {
                for j in new_range {
                    out.push_str(&text_to_html(&new_paras[j]));
                }
                keep_images(&mut out, old_range);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn message_document_lets_scrolling_continue_to_the_list() {
        // 文档里设了 overscroll-behavior 就会把滚轮拦在邮件内部，到底后列表不再滚动。
        let doc = super::email_srcdoc("<p>hi</p>", false, None);
        assert!(!doc.contains("overscroll"));
    }

    #[test]
    fn signature_survives_editing_and_stays_out_of_ai_revisions() {
        let sig = super::signature_html("Lin & Co.\r\n<市场部> \"A\"");
        let blank = super::signed_body("", &sig);
        assert!(super::empty_signed_body(
            &super::clean_composer_html(&blank),
            &sig
        ));
        let html = super::signed_body("<p>初稿</p>", &sig).replace("Lin", "Maya");
        let (body, edited) = super::split_signature(&html);
        assert_eq!(body, "<p>初稿</p>");
        let repeated = format!("定稿\n\n{}", super::html_to_text(edited));
        assert_eq!(
            super::without_generated_signature(&repeated, edited),
            "定稿"
        );
        let revised = super::signed_body("<p>定稿</p>", edited);
        assert_eq!(
            super::html_to_text(&revised).matches("Maya & Co.").count(),
            1
        );
        assert!(!sig.contains("<市场部>"));
        assert_eq!(super::split_signature("<p>手动删除了签名</p>").1, "");
        // 改名前保存的草稿：签名段的类名保留，照样认出。
        let legacy =
            super::clean_composer_html("<p>Hi</p><p class=\"letterdesk-signature\">— Lin</p>");
        assert_eq!(super::split_signature(&legacy).0, "<p>Hi</p>");
    }

    use super::*;

    const MALICIOUS: &str = r##"<p>Hello</p>
<script>parent.__pwned='script'</script>
<img src="x" onerror="parent.__pwned='onerror'">
<svg onload="parent.__pwned='svg'"></svg>
<a href="javascript:parent.__pwned='link'">click</a>
<a href="data:text/html,<script>alert(1)</script>">data link</a>
<meta http-equiv="refresh" content="0;url=https://attacker.example/">
<form action="https://attacker.example/"><input name="p"></form>
<iframe src="https://attacker.example/"></iframe>
<object data="https://attacker.example/x.swf"></object>
<table bgcolor="#eee"><tr><td style="color:red">cell</td></tr></table>
<img src="https://tracker.example/pixel.gif" alt="pixel">"##;

    #[test]
    fn email_sanitizer_removes_executable_content() {
        let clean = sanitize_email(MALICIOUS);
        for bad in [
            "<script",
            "onerror",
            "onload",
            "javascript:",
            "data:text/html",
            "<meta",
            "<form",
            "<input",
            "<iframe",
            "<object",
            "__pwned",
        ] {
            assert!(!clean.contains(bad), "仍包含 {bad}: {clean}");
        }
        // 排版和普通图片保留。
        assert!(clean.contains("<table"));
        assert!(clean.contains("style=\"color:red\""));
        assert!(clean.contains("https://tracker.example/pixel.gif"));
        assert!(clean.contains("rel=\"noopener noreferrer\""));
    }

    #[test]
    fn mailto_links_are_routed_to_the_app_and_cannot_be_forged() {
        let clean = sanitize_email(
            "<a href=\"MAILTO:maya@example.com?subject=Hi\">a</a><a href=\"parley-mailto:x@y.z\">b</a><a href=\"https://e.com\">c</a>",
        );
        assert!(
            clean.contains("href=\"parley-mailto:maya@example.com?subject=Hi\""),
            "{clean}"
        );
        assert!(!clean.contains("x@y.z"), "{clean}");
        assert!(clean.contains("href=\"https://e.com\""));
    }

    #[test]
    fn email_document_has_csp_and_remote_image_switch() {
        let on = email_srcdoc("<p>x</p>", true, None);
        assert!(on.contains("Content-Security-Policy"));
        assert!(on.contains("default-src 'none'"));
        assert!(on.contains("img-src data: cid: https: http:"));
        let off = email_srcdoc("<p>x</p>", false, None);
        assert!(off.contains("img-src data: cid:;"));
        assert!(!off.contains("https: http:"));
    }

    #[test]
    fn message_colors_follow_the_app_theme() {
        // 没有自带颜色：用应用的深浅配色，背景透明。
        for plain in [
            "<p>Hi <b>Maya</b>, see <a href=\"https://e.com/color\">colors</a></p>",
            "<p style=\"font-family:serif\">x</p><style>p{margin:0}</style>",
            "<p>a &lt;font color=\"red\"&gt; b</p>",
        ] {
            let doc = email_srcdoc(plain, false, None);
            assert!(doc.contains("color-scheme:light dark"), "{plain}");
            assert!(!doc.contains("invert"), "{plain}");
        }
        // 自带颜色：浅色时白底原样显示，深色时反色。
        for designed in [
            "<table bgcolor=\"#ffffff\"><tr><td>x</td></tr></table>",
            "<font color=\"#333\">x</font>",
            "<table><tr><td style=\"background-color:#fff\">x</td></tr></table>",
            "<p style=\"COLOR: #333\">x</p>",
            "<style>.x{color:#333}</style><p class=\"x\">x</p>",
        ] {
            let doc = email_srcdoc(designed, false, None);
            assert!(doc.contains("color-scheme:light}"), "{designed}");
            assert!(doc.contains("invert(1)"), "{designed}");
        }
        // 自己写了深色样式的邮件交给它自己处理。
        let own_dark = email_srcdoc(
            "<style>p{color:#333}@media (prefers-color-scheme: dark){p{color:#eee}}</style><p>x</p>",
            false,
            None,
        );
        assert!(own_dark.contains("color-scheme:light dark"));
        assert!(!own_dark.contains("invert"));
    }

    #[test]
    fn composer_keeps_simple_formatting_only() {
        let dirty = r#"<p><b>Hi</b> <span style="color:red" onclick="x()">there</span></p><script>bad()</script><style>p{}</style><p><a href="javascript:x()">bad</a> <a href="https://example.com/a?b=1&amp;c=2">ok</a></p><ul><li>one</li></ul>"#;
        let clean = clean_composer_html(dirty);
        assert_eq!(
            clean,
            "<p><b>Hi</b> there</p><p><a rel=\"noopener noreferrer\">bad</a> <a href=\"https://example.com/a?b=1&amp;c=2\" rel=\"noopener noreferrer\">ok</a></p><ul><li>one</li></ul>"
        );
    }

    #[test]
    fn text_and_html_round_trip() {
        let text = "Hi Maya,\n\nThursday works.\nSee you then.\n\nBest,";
        let html = text_to_html(text);
        assert_eq!(
            html,
            "<p>Hi Maya,</p><p>Thursday works.<br>See you then.</p><p>Best,</p>"
        );
        assert_eq!(html_to_text(&html), text);
        assert_eq!(text_to_html("a < b & c"), "<p>a &lt; b &amp; c</p>");
    }

    #[test]
    fn html_to_text_handles_lists_links_and_entities() {
        let html = "<p>Points:</p><ol><li>first</li><li>second &amp; more</li></ol><ul><li>dot</li></ul><p>See <a href=\"https://example.com\">site</a> or <a href=\"mailto:a@b.com\">a@b.com</a>.</p><div>Chrome&nbsp;line<br>next</div>";
        assert_eq!(
            html_to_text(html),
            "Points:\n\n1. first\n2. second & more\n\n- dot\n\nSee site <https://example.com> or a@b.com.\n\nChrome line\nnext"
        );
    }

    #[test]
    fn splits_top_level_blocks() {
        let html = "<p><b>Hi</b> Maya,</p><ul><li>a</li><li>b</li></ul>loose <i>text</i><div><div>nested</div></div>";
        assert_eq!(
            split_blocks(html),
            vec![
                "<p><b>Hi</b> Maya,</p>",
                "<ul><li>a</li><li>b</li></ul>",
                "loose <i>text</i>",
                "<div><div>nested</div></div>",
            ]
        );
    }

    #[test]
    fn merge_keeps_formatting_of_unchanged_paragraphs() {
        let old = "<p><b>Hi</b> Maya,</p><p>Thursday doesn't work.</p><ul><li>a</li><li><a href=\"https://x.com\">b</a></li></ul><p>Best,</p>";
        let current_text = html_to_text(old);
        let new_text = current_text.replace("Thursday doesn't work.", "Thursday works.");
        assert_eq!(
            merge_formatting(old, &new_text),
            "<p><b>Hi</b> Maya,</p><p>Thursday works.</p><ul><li>a</li><li><a href=\"https://x.com\">b</a></li></ul><p>Best,</p>"
        );
    }

    #[test]
    fn merge_handles_inserted_and_removed_paragraphs() {
        let old = "<div><b>Hi</b></div><div>remove me</div><div>keep <i>this</i></div>";
        let new_text = "Hi\n\nkeep this\n\nnew line";
        assert_eq!(
            merge_formatting(old, new_text),
            "<div><b>Hi</b></div><div>keep <i>this</i></div><p>new line</p>"
        );
    }

    #[test]
    fn merge_keeps_pasted_images() {
        let img = "<img src=\"data:image/png;base64,iVBORw==\">";
        let old = format!("<p>Hi Maya,</p><p>{img}</p><p>See {img} above.</p><p>Best,</p>");
        let new_text = "Hi Maya,\n\nPlease see the screenshot.\n\nBest,";
        assert_eq!(
            merge_formatting(&old, new_text),
            // 改写的段落之后放回原来那几段里的图片，一张都不丢。
            format!(
                "<p>Hi Maya,</p><p>Please see the screenshot.</p><p>{img}{img}</p><p>Best,</p>"
            )
        );
    }

    #[test]
    fn composer_keeps_only_embedded_images() {
        let png = "data:image/png;base64,iVBORw==";
        let clean = clean_composer_html(&format!(
            "<p>a<img src=\"{png}\" width=\"10\" onerror=\"x()\" alt=\"shot\"></p>\
             <img src=\"https://tracker.example/p.gif\"><img src=\"data:image/svg+xml;base64,PHN2Zz4=\">\
             <a href=\"{png}\">link</a>"
        ));
        assert_eq!(
            clean,
            format!(
                "<p>a<img src=\"{png}\" width=\"10\" alt=\"shot\"></p><a rel=\"noopener noreferrer\">link</a>"
            )
        );
        assert!(has_body(&format!("<p><img src=\"{png}\"></p>")));
        assert!(!has_body("<p><br></p>"));
        assert!(!empty_signed_body(
            &format!("<p><img src=\"{png}\"></p>"),
            ""
        ));
    }
}
