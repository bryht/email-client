//! 写信框：浏览器的 contenteditable 负责输入、光标和输入法；
//! 格式命令、内容清洗、纯文本转换和草稿填入由 Rust 负责，不使用 JS 编辑器库。

use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use crate::mail_html::{
    clean_composer_html, html_to_text, merge_formatting, signed_body, split_signature,
};
use dioxus::prelude::*;

pub const EDITOR_ID: &str = "ld-composer";

/// 把 Rust 字符串变成安全的 JS 字符串字面量。
pub fn js_string(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

/// 在 Rust 收到值之后才让 WebView 释放查询。单纯 await JS 的返回值时，
/// WebKit 可能先回收查询，使已完成的 DOM 读取在 Rust 侧得到 EvalError::Finished。
pub async fn read_dom(script: &str) -> Result<serde_json::Value, document::EvalError> {
    use futures_util::future::{Either, select};
    struct Acknowledge(document::Eval);
    impl Drop for Acknowledge {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let mut query = document::eval(&format!(
        "const value = await (async () => {{ {script} }})();
         dioxus.send(value ?? null);
         await dioxus.recv();"
    ));
    let _acknowledge = Acknowledge(query);
    let finished = query.join();
    let value = query.recv();
    futures_util::pin_mut!(finished, value);
    // 脚本抛出异常时 join 会先返回错误；正常执行则先收到快照。
    match select(value, finished).await {
        Either::Left((result, _)) | Either::Right((result, _)) => result,
    }
}

/// 读取编辑区当前 HTML（未清洗）。
pub async fn read_editor_html() -> Option<String> {
    let js = format!(
        "const el = document.getElementById({id}); return el ? el.innerHTML : '';",
        id = js_string(EDITOR_ID)
    );
    read_dom(&js)
        .await
        .ok()
        .and_then(|v| v.as_str().map(String::from))
}

/// 用（已清洗的）HTML 替换编辑区内容，并把光标放到末尾。
fn write_js(html: &str) -> String {
    // 浏览时也会显示默认落款。此时抢焦点会让后台同步误以为用户正在输入。
    let (body, footer) = crate::mail_html::split_signature(html);
    let only_signature = !footer.is_empty() && html_to_text(body).trim().is_empty();
    format!(
        "const el = document.getElementById({id});
         if (!el) {{ return null; }}
         el.innerHTML = {html};
         if ({only_signature} && document.activeElement !== el) return el.innerHTML;
         el.focus();
         const r = document.createRange();
         const sig = el.querySelector(':scope > p.letterdesk-signature');
         if (sig?.previousElementSibling) {{
             r.selectNodeContents(sig.previousElementSibling);
         }} else {{
             r.selectNodeContents(el);
         }}
         r.collapse(false);
         const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
         return el.innerHTML;",
        id = js_string(EDITOR_ID),
        html = js_string(html)
    )
}

/// 展开写信框后把光标放进编辑区：正文末尾、落款之前。等面板显示出来再聚焦。
pub fn focus_editor() {
    document::eval(&format!(
        "requestAnimationFrame(() => {{
             const el = document.getElementById({id});
             if (!el || el.offsetParent === null) return;
             el.focus();
             const r = document.createRange();
             const sig = el.querySelector(':scope > p.letterdesk-signature');
             r.selectNodeContents(sig?.previousElementSibling ?? el);
             r.collapse(false);
             const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
         }});",
        id = js_string(EDITOR_ID)
    ));
}

/// 用（已清洗的）HTML 替换编辑区内容，并把光标放到末尾。不等待完成；
/// 用于流式写入等只需保证先后顺序的场合。
pub fn write_editor_html(html: &str) {
    document::eval(&write_js(html));
}

/// 与 [`write_editor_html`] 相同，但等待写入完成，并返回写入后编辑区的 HTML；
/// 找不到编辑区时返回 `None`。
pub async fn set_editor_html(html: &str) -> Option<String> {
    read_dom(&write_js(html))
        .await
        .ok()
        .and_then(|v| v.as_str().map(String::from))
}

/// 格式命令。由浏览器在当前选区上执行。
#[derive(Clone, Copy, PartialEq)]
pub enum Format {
    Bold,
    Italic,
    Underline,
    BulletList,
    NumberedList,
    Link,
    Clear,
}

impl Format {
    fn command(self) -> &'static str {
        match self {
            Format::Bold => "bold",
            Format::Italic => "italic",
            Format::Underline => "underline",
            Format::BulletList => "insertUnorderedList",
            Format::NumberedList => "insertOrderedList",
            Format::Link => "createLink",
            Format::Clear => "removeFormat",
        }
    }
}

fn apply_format(format: Format, value: Option<&str>) {
    let js = format!(
        "const el = document.getElementById({id});
         if (el) {{
             el.focus();
             const saved = window.__ldLinkRange;
             window.__ldLinkRange = null;
             if (saved && el.contains(saved.commonAncestorContainer)) {{
                 const s = window.getSelection(); s.removeAllRanges(); s.addRange(saved);
             }}
             document.execCommand({cmd}, false, {val});
             el.dispatchEvent(new Event('input', {{ bubbles: true }}));
         }}",
        id = js_string(EDITOR_ID),
        cmd = js_string(format.command()),
        val = value.map(js_string).unwrap_or_else(|| "null".into())
    );
    document::eval(&js);
}

/// 粘贴图片（例如 Windows 截图、从网页或图片查看器复制的图片）：剪贴板里只有图片、没有文字时，
/// 读出图片，作为 `data:` 图片插入光标处，再交给 Rust 清洗。发信时这些图片作为内嵌部分随邮件发出。
///
/// 太大的图片先缩小、改用 JPEG 压缩，单张不超过 [`MAX_PASTED_IMAGE`]：Outlook 账号逐张上传图片，
/// 每张须小于 3 MB。剪贴板同时有文字时（如从 Word 复制）照常粘贴文字。
/// 在 `paste` 事件中执行，`el` 是编辑区，`snapshot` 把编辑区内容传回 Rust，`e` 是事件。
const PASTE_IMAGES_JS: &str = r#"
const data = e.clipboardData;
if (!data) return;
const files = [...data.items]
    .filter((item) => item.kind === 'file' && item.type.startsWith('image/'))
    .map((item) => item.getAsFile())
    .filter(Boolean);
if (!files.length || (data.getData('text/plain') || '').trim()) return;
e.preventDefault();
e.stopPropagation();
const sel = window.getSelection();
const range = sel.rangeCount && el.contains(sel.getRangeAt(0).commonAncestorContainer)
    ? sel.getRangeAt(0).cloneRange() : null;
const MAX = __MAX__;
const size = (url) => Math.floor((url.length - url.indexOf(',') - 1) * 3 / 4);
const read = (file) => new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : null);
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
});
const encode = (img, scale, type, quality) => {
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
    const ctx = canvas.getContext('2d');
    if (type === 'image/jpeg') { ctx.fillStyle = '#fff'; ctx.fillRect(0, 0, canvas.width, canvas.height); }
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
    return canvas.toDataURL(type, quality);
};
const prepare = async (file) => {
    const url = await read(file);
    if (!url) return null;
    if (/^data:image\/(png|jpeg|gif|webp);base64,/.test(url) && size(url) <= MAX) return url;
    const img = new Image();
    img.src = url;
    try { await img.decode(); } catch { return null; }
    if (!img.naturalWidth) return null;
    let scale = Math.min(1, 2560 / Math.max(img.naturalWidth, img.naturalHeight));
    for (let round = 0; round < 6; round++, scale *= 0.75) {
        const png = encode(img, scale, 'image/png');
        if (size(png) <= MAX) return png;
        for (const quality of [0.9, 0.8, 0.7]) {
            const jpeg = encode(img, scale, 'image/jpeg', quality);
            if (size(jpeg) <= MAX) return jpeg;
        }
    }
    return null;
};
(async () => {
    const urls = (await Promise.all(files.map(prepare))).filter(Boolean);
    if (!urls.length) return;
    el.focus();
    if (range && el.contains(range.commonAncestorContainer)) {
        const s = window.getSelection(); s.removeAllRanges(); s.addRange(range);
    }
    document.execCommand('insertHTML', false, urls.map((u) => `<img src="${u}">`).join(''));
    snapshot();
})();
"#;

/// 粘贴图片的大小上限（字节）。
const MAX_PASTED_IMAGE: usize = 2_500_000;

#[derive(Props, Clone, PartialEq)]
pub struct ComposerProps {
    /// Rust 一侧保存的内容：始终是清洗后的 HTML。与回复建议面板共用。
    pub content: Signal<String>,
    #[props(default)]
    pub disabled: bool,
    #[props(default)]
    pub on_mount: Option<EventHandler<std::rc::Rc<MountedData>>>,
}

#[component]
pub fn Composer(props: ComposerProps) -> Element {
    if !crate::platform::WEBVIEW {
        #[cfg(all(feature = "native", not(feature = "webview")))]
        if use_hook(|| !props.content.peek().contains("<img")) {
            return rsx! { crate::platform::native_editor::RichComposer { ..props } };
        }
        return rsx! { NativeComposer { ..props } };
    }
    let mut content = props.content;
    let mut link_url = use_signal(|| String::from("https://"));
    // 链接地址栏只在需要时出现。打开时记下编辑区的选区，应用时恢复，链接加在选中的文字上。
    let mut link_open = use_signal(|| false);
    // Dioxus 只在表单控件的 input 事件中传递 value。通过相邻的隐藏控件
    // 传回事件发生时的 HTML，避免异步读回漏掉最后的输入或丢失格式。
    use_effect(move || {
        document::eval(&format!(
            "const el = document.getElementById({id});
             if (!el) return;
             const field = el.parentElement.querySelector('textarea[data-editor-snapshot]');
             const snapshot = () => {{
                 field.value = el.innerHTML;
                 field.dispatchEvent(new Event('input', {{ bubbles: true }}));
             }};
             el.addEventListener('input', snapshot);
             el.addEventListener('compositionend', snapshot);
             el.addEventListener('blur', snapshot);
             el.addEventListener('paste', (e) => {{ {paste} }});
             el.contentEditable = 'true';",
            id = js_string(EDITOR_ID),
            paste = PASTE_IMAGES_JS.replace("__MAX__", &MAX_PASTED_IMAGE.to_string()),
        ));
        let html = content.peek();
        if !html.is_empty() {
            write_editor_html(&html);
        }
    });

    let format_button = move |label: Element, title: &'static str, format: Format| {
        rsx! {
            button {
                class: "tool",
                title: "{title}",
                aria_label: "{title}",
                // 按下时阻止默认行为，避免编辑区失去选区。
                onmousedown: move |e| e.prevent_default(),
                onclick: move |_| {
                    apply_format(format, None);
                },
                {label}
            }
        }
    };
    let mut apply_link = move || {
        let url = link_url.read().trim().to_owned();
        if url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:") {
            apply_format(Format::Link, Some(&url));
            link_open.set(false);
            link_url.set("https://".into());
        }
    };
    let mut close_link = move || {
        link_open.set(false);
        document::eval(&format!("const el = document.getElementById({id}); const saved = window.__ldLinkRange; window.__ldLinkRange = null;
             if (el) {{ el.focus(); if (saved) {{ const s = window.getSelection(); s.removeAllRanges(); s.addRange(saved); }} }}",
            id = js_string(EDITOR_ID)
        ));
    };
    let glyph = |icon: Icon| rsx! { Glyph { icon } };

    let plain = html_to_text(&content.read());

    rsx! {
        div { class: "composer-pane",
            div { class: "toolbar", role: "toolbar", aria_label: tr("格式", "Formatting"),
                {format_button(rsx! { "B" }, {tr("粗体", "Bold")}, Format::Bold)}
                {format_button(rsx! { span { class: "tool-i", "I" } }, {tr("斜体", "Italic")}, Format::Italic)}
                {format_button(rsx! { span { class: "tool-u", "U" } }, {tr("下划线", "Underline")}, Format::Underline)}
                span { class: "tool-sep" }
                {format_button(glyph(Icon::BulletList), {tr("项目符号列表", "Bulleted list")}, Format::BulletList)}
                {format_button(glyph(Icon::NumberedList), {tr("编号列表", "Numbered list")}, Format::NumberedList)}
                span { class: "tool-sep" }
                button {
                    class: if link_open() { "tool pressed" } else { "tool" },
                    title: tr("把选中文字设为链接", "Link the selected text"),
                    aria_label: tr("链接", "Link"),
                    aria_expanded: "{link_open()}",
                    onmousedown: move |e| e.prevent_default(),
                    onclick: move |_| {
                        if link_open() {
                            close_link();
                            return;
                        }
                        document::eval(&format!("const el = document.getElementById({id}); const s = window.getSelection();
                             window.__ldLinkRange = el && s.rangeCount && el.contains(s.getRangeAt(0).commonAncestorContainer) ? s.getRangeAt(0).cloneRange() : null;
                             setTimeout(() => {{ const i = document.getElementById('ld-link-url'); i?.focus(); i?.select(); }}, 0);",
                            id = js_string(EDITOR_ID)
                        ));
                        link_open.set(true);
                    },
                    {glyph(Icon::Link)}
                }
                {format_button(glyph(Icon::ClearFormat), {tr("清除格式", "Clear formatting")}, Format::Clear)}
            }
            if link_open() {
                div { class: "link-pop",
                    input {
                        id: "ld-link-url",
                        class: "link-input",
                        aria_label: tr("链接地址", "Link address"),
                        placeholder: "https://",
                        value: "{link_url}",
                        oninput: move |e| link_url.set(e.value()),
                        onkeydown: move |e| {
                            if e.key() == Key::Named(NamedKey::Enter) { e.prevent_default(); apply_link(); }
                            else if e.key() == Key::Named(NamedKey::Escape) { e.prevent_default(); close_link(); }
                        },
                    }
                    button { class: "primary", onmousedown: move |e| e.prevent_default(), onclick: move |_| apply_link(), {tr("添加链接", "Add link")} }
                    button { class: "ghost", onclick: move |_| close_link(), {tr("取消", "Cancel")} }
                }
            }
            div {
                id: EDITOR_ID,
                role:"textbox", "aria-label": tr("回复正文", "Message body"), "aria-multiline":"true",
                "data-placeholder": tr("在这里写信…", "Write your message…"),
                class: "editor",
                spellcheck: "true",
                onpaste: move |_| {
                    // 粘贴的内容可能带样式、脚本或事件属性：等浏览器插入后读回，清洗，再写回。
                    spawn(async move {
                        let wait = document::eval("await new Promise(r => setTimeout(r, 0)); return true;");
                        let _ = wait.await;
                        if let Some(raw) = read_editor_html().await {
                            let clean = clean_composer_html(&raw);
                            if clean != raw {
                                write_editor_html(&clean);
                            }
                            content.set(clean);
                        }
                    });
                },
            }
            textarea {
                hidden: true,
                "data-editor-snapshot": "",
                oninput: move |event| {
                    let html = clean_composer_html(&event.value());
                    if *content.peek() != html {
                        content.set(html);
                    }
                },
            }
            details { class: "plain",
                summary { title: tr("发信时同时附上的纯文本版本", "The plain-text version sent along with the message"), {t!("纯文本预览 · {} 字", "Plain-text preview · {} characters", plain.chars().count())} }
                pre { "{plain}" }
            }
        }
    }
}

#[component]
fn NativeComposer(props: ComposerProps) -> Element {
    let mut content = props.content;
    let mut emitted = use_signal(|| content.peek().clone());
    let mut original = use_signal(|| content.peek().clone());
    let mut revision = use_signal(|| 0u64);
    // Rust 可以恢复草稿、填入建议或清空已发内容。只在外部替换时重建
    // 原生控件，让正常输入保留 Blitz 的光标、选区和输入法组合状态。
    use_effect(move || {
        let html = content();
        if html != *emitted.peek() {
            emitted.set(html.clone());
            original.set(html);
            revision += 1;
        }
    });
    let initial = original.read();
    let (_, signature) = split_signature(&initial);
    let mut text = html_to_text(&initial);
    if !signature.is_empty() && html_to_text(split_signature(&initial).0).is_empty() {
        text.insert_str(0, "\n\n");
    }
    rsx! {
        div { class: "composer-pane",
            textarea {
                key: "{revision}", id: EDITOR_ID, class: "editor native-editor",
                aria_label: tr("邮件正文", "Message body"),
                placeholder: tr("在这里写信…", "Write your message…"),
                disabled: props.disabled,
                onmounted: move |e| {
                    if let Some(mount) = props.on_mount { mount.call(e.data()); }
                },
                oninput: move |e| {
                    let html = native_body(&original.peek(), &e.value());
                    if html != *content.peek() {
                        emitted.set(html.clone());
                        content.set(html);
                    }
                },
                "{text}"
            }
        }
    }
}

fn native_body(original: &str, text: &str) -> String {
    let (body, signature) = split_signature(original);
    let footer = html_to_text(signature);
    if !footer.is_empty()
        && let Some(message) = text.strip_suffix(&footer)
        && (message.is_empty() || message.ends_with('\n'))
    {
        return signed_body(&merge_formatting(body, message), signature);
    }
    merge_formatting(original, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_edit_preserves_unedited_formatting_images_and_signature() {
        let image = r#"<img src="data:image/png;base64,abcd">"#;
        let original = format!("<p><b>Original</b></p><p>Change me{image}</p>");
        let signature = crate::mail_html::signature_html("Maya");
        let edited = native_body(
            &signed_body(&original, &signature),
            "Original\n\nUpdated & completed\n\nMaya",
        );
        assert_eq!(
            edited,
            format!(
                "<p><b>Original</b></p><p>Updated &amp; completed</p><p>{image}</p>{signature}"
            )
        );
    }
}
