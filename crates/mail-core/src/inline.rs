//! 正文中的内嵌图片。
//!
//! 来信的内嵌图片放在 MIME 的 `multipart/related` 中，正文用 `cid:` 引用（RFC 2392）；
//! 写信框里粘贴的图片则直接是 `data:` 地址。两者在这里互相转换：
//! - 显示来信、读回草稿时把 `cid:` 换成 `data:`，图片随正文一起显示；
//! - 发信、写入草稿箱时把 `data:` 换成 `cid:`，图片作为内嵌部分随邮件发出。

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mail_parser::{MessageParser, MimeHeaders};
use sha2::{Digest, Sha256};

/// 一张内嵌图片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    /// 不带尖括号的 Content-ID。
    pub content_id: String,
    /// 小写的 MIME 类型，例如 `image/png`。
    pub content_type: String,
    pub data: Vec<u8>,
}

impl InlineImage {
    /// 附件文件名：内容摘要加扩展名，同一张图总是同一个名字。
    pub fn file_name(&self) -> String {
        let stem = self
            .content_id
            .split('@')
            .next()
            .unwrap_or("image")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(40)
            .collect::<String>();
        let stem = if stem.is_empty() {
            "image".into()
        } else {
            stem
        };
        format!("{stem}.{}", extension(&self.content_type))
    }

    /// `data:` 地址。
    pub fn data_uri(&self) -> String {
        data_uri(&self.content_type, &self.data)
    }
}

/// 写信框发出的内嵌图片 Content-ID 都以此结尾，便于在服务端草稿中认出由 parley 管理的图片。
pub const CONTENT_ID_DOMAIN: &str = "parley";

/// 可以内嵌显示的图片类型。SVG 不在其中：它可以带脚本，也很少用作内嵌图片。
const IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/gif",
    "image/webp",
    "image/bmp",
];

fn extension(content_type: &str) -> &'static str {
    match content_type {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "png",
    }
}

pub fn is_inline_image_type(content_type: &str) -> bool {
    IMAGE_TYPES.contains(&content_type.to_ascii_lowercase().as_str())
}

pub fn data_uri(content_type: &str, data: &[u8]) -> String {
    format!("data:{content_type};base64,{}", STANDARD.encode(data))
}

/// 邮件中带 Content-ID 的图片部分，按原顺序。
pub fn inline_images(raw: &[u8]) -> Vec<InlineImage> {
    let Some(msg) = MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    msg.attachments()
        .filter_map(|part| {
            let content_id = part.content_id().map(clean_content_id)?;
            let content_type = crate::message::content_type(part);
            (!content_id.is_empty() && is_inline_image_type(&content_type)).then(|| InlineImage {
                content_id,
                content_type,
                data: part.contents().to_vec(),
            })
        })
        .collect()
}

pub(crate) fn clean_content_id(id: &str) -> String {
    id.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_owned()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 正文中的 `cid:` 地址：返回每处地址在正文中的范围和解码后的 Content-ID。
/// 只认属性值或 CSS `url(` 开头的地址，正文文字里的 “cid:” 不算。
fn cid_urls(html: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("cid:").map(|p| p + from) {
        from = pos + 4;
        let before = lower[..pos].trim_end_matches([' ', '\t', '\r', '\n']);
        if !(before.ends_with(['"', '\'', '=']) || before.ends_with("url(")) {
            continue;
        }
        let end = html[from..]
            .find(['"', '\'', '(', ')', '<', '>', ' ', '\t', '\r', '\n'])
            .map_or(html.len(), |e| e + from);
        let id = clean_content_id(&percent_decode(&html[from..end]));
        if !id.is_empty() {
            found.push((pos..end, id));
        }
        from = end;
    }
    found
}

/// 正文用 `cid:` 引用的 Content-ID（去重）。
pub fn referenced_content_ids(html: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for (_, id) in cid_urls(html) {
        if !ids.iter().any(|i| i.eq_ignore_ascii_case(&id)) {
            ids.push(id);
        }
    }
    ids
}

/// 把正文中的 `cid:` 地址换成对应图片的 `data:` 地址；找不到的保持原样。
pub fn embed_inline_images(html: &str, images: &[InlineImage]) -> String {
    let urls = cid_urls(html);
    if urls.is_empty() || images.is_empty() {
        return html.to_owned();
    }
    let find = |id: &str| {
        images.iter().find(|i| i.content_id == id).or_else(|| {
            images
                .iter()
                .find(|i| i.content_id.eq_ignore_ascii_case(id))
        })
    };
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    for (range, id) in urls {
        if let Some(image) = find(&id) {
            out.push_str(&html[last..range.start]);
            out.push_str(&image.data_uri());
            last = range.end;
        }
    }
    out.push_str(&html[last..]);
    out
}

/// 把正文中 `src="data:image/…;base64,…"` 的图片换成 `cid:` 引用，返回新的正文和图片。
/// Content-ID 由图片内容决定：同一张图粘贴两次只发一份，重写草稿时也不会变。
/// 输入是清洗后的 HTML（属性值一律用双引号）。
pub fn extract_data_images(html: &str) -> (String, Vec<InlineImage>) {
    const MARK: &str = "src=\"data:";
    let mut images: Vec<InlineImage> = Vec::new();
    let mut out = String::with_capacity(html.len().min(64 * 1024));
    let mut rest = html;
    while let Some(pos) = rest.find(MARK) {
        let value_start = pos + "src=\"".len();
        out.push_str(&rest[..value_start]);
        rest = &rest[value_start..];
        let end = rest.find('"').unwrap_or(rest.len());
        let url = &rest[..end];
        match decode_data_url(url) {
            Some((content_type, data)) => {
                let digest = Sha256::digest(&data);
                let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
                let content_id = format!("img-{hex}@{CONTENT_ID_DOMAIN}");
                out.push_str("cid:");
                out.push_str(&content_id);
                if !images.iter().any(|i| i.content_id == content_id) {
                    images.push(InlineImage {
                        content_id,
                        content_type,
                        data,
                    });
                }
            }
            None => out.push_str(url),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    (out, images)
}

/// 解析 `data:image/png;base64,....`，只接受可内嵌的图片类型。
pub fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let content_type = parts.next()?.trim().to_ascii_lowercase();
    if !is_inline_image_type(&content_type) || !parts.any(|p| p.trim() == "base64") {
        return None;
    }
    let payload: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let data = STANDARD.decode(payload.as_bytes()).ok()?;
    let content_type = if content_type == "image/jpg" {
        "image/jpeg".to_owned()
    } else {
        content_type
    };
    Some((content_type, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELATED: &[u8] = b"From: Maya <maya@example.com>\r\nTo: lin@example.com\r\nSubject: Screenshot\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=R\r\n\r\n--R\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>See:</p><img src=\"cid:image001.png@01DB1234.5678\"><img src=\"CID:missing@x\">\r\n--R\r\nContent-Type: image/png; name=\"image001.png\"\r\nContent-ID: <image001.png@01DB1234.5678>\r\nContent-Disposition: inline; filename=\"image001.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n--R--\r\n";

    #[test]
    fn cid_images_become_data_urls() {
        let images = inline_images(RELATED);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].content_id, "image001.png@01DB1234.5678");
        assert_eq!(images[0].content_type, "image/png");
        assert_eq!(images[0].data, b"\x89PNG");
        let email = crate::Email::parse(RELATED).unwrap();
        let html = embed_inline_images(&email.html, &images);
        assert!(
            html.contains("<img src=\"data:image/png;base64,iVBORw==\">"),
            "{html}"
        );
        // 找不到的图片保持原样。
        assert!(html.contains("CID:missing@x"));
        assert_eq!(
            referenced_content_ids(&email.html),
            vec!["image001.png@01DB1234.5678", "missing@x"]
        );
    }

    #[test]
    fn only_urls_count_as_references() {
        let html =
            "<p>cid:abc</p><div style=\"background:url(cid:bg%40x)\"></div><img src='cid:a@b'>";
        assert_eq!(referenced_content_ids(html), vec!["bg@x", "a@b"]);
    }

    #[test]
    fn data_images_round_trip_through_content_ids() {
        let png = data_uri("image/png", b"\x89PNG-one");
        let html = format!(
            "<p>a<img src=\"{png}\"></p><p><img src=\"{png}\"><img src=\"data:image/svg+xml;base64,PHN2Zz4=\"></p>"
        );
        let (cids, images) = extract_data_images(&html);
        assert_eq!(images.len(), 1, "same picture is sent once");
        let id = &images[0].content_id;
        assert!(id.ends_with("@parley"));
        assert_eq!(cids.matches(&format!("cid:{id}")).count(), 2);
        // SVG 不当作内嵌图片。
        assert!(cids.contains("data:image/svg+xml"));
        assert!(images[0].file_name().ends_with(".png"));
        assert_eq!(embed_inline_images(&cids, &images), html);
        // 同一张图总是同一个 Content-ID。
        assert_eq!(extract_data_images(&html).1, images);
    }

    #[test]
    fn bad_data_urls_are_left_alone() {
        assert!(decode_data_url("data:image/png;base64,***").is_none());
        assert!(decode_data_url("data:text/html;base64,PHA+").is_none());
        assert!(decode_data_url("data:image/png,raw").is_none());
        assert_eq!(
            decode_data_url("data:image/JPG;base64,/9j/").unwrap().0,
            "image/jpeg"
        );
    }
}
