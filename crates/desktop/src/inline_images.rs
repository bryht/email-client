//! 来信正文中用 `cid:` 引用的内嵌图片（截图、签名里的标志等）。
//!
//! 图片在 MIME 原文中，解析出的邮件只记了附件名称和大小。显示正文时在后台读取原文、
//! 取出图片，缓存起来；取到之前正文照常显示，取到后换成 `data:` 地址重新显示。
//! 图片不经网络，所以不受“显示远程图片”设置限制。
use crate::collection::MessageKey;
use dioxus::prelude::*;
use futures_channel::oneshot;
use mail_core::InlineImage;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 缓存键：邮箱目录和邮件标识。切换邮箱后来源序号会重用，所以不用 [`MessageKey::source`]。
type Key = (PathBuf, String);

static CACHE: GlobalSignal<HashMap<Key, Arc<Vec<InlineImage>>>> = Signal::global(HashMap::new);
static LOADING: Mutex<Option<HashSet<Key>>> = Mutex::new(None);

/// 最多缓存这么多封邮件的图片。
const MAX_MESSAGES: usize = 40;
/// 单张图片和一封邮件全部图片的上限，超出的不内嵌显示（仍可从附件打开）。
const MAX_IMAGE: usize = 10 * 1024 * 1024;
const MAX_TOTAL: usize = 25 * 1024 * 1024;

fn references_cid(html: &str) -> bool {
    html.as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"cid:"))
}

/// 这封邮件正文引用的内嵌图片。还没取到时在后台开始读取并返回 `None`，取到后界面自动重新渲染。
pub fn images(
    key: Option<&MessageKey>,
    dir: Option<&Path>,
    html: &str,
) -> Option<Arc<Vec<InlineImage>>> {
    let (key, dir) = (key?, dir?);
    if !references_cid(html) {
        return None;
    }
    let slot: Key = (dir.to_owned(), key.id.clone());
    if let Some(found) = CACHE.read().get(&slot) {
        return Some(found.clone());
    }
    load(slot);
    None
}

fn load(slot: Key) {
    {
        let mut loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
        if !loading
            .get_or_insert_with(HashSet::new)
            .insert(slot.clone())
        {
            return;
        }
    }
    let (tx, rx) = oneshot::channel();
    let (dir, id) = slot.clone();
    std::thread::spawn(move || {
        let images = crate::attachments::read_raw(&dir, &id)
            .map(|raw| limit(mail_core::inline::inline_images(&raw)))
            .unwrap_or_default();
        let _ = tx.send(images);
    });
    dioxus::core::spawn_forever(async move {
        // 读取失败也记下空结果，免得每次渲染都重读。
        let images = rx.await.unwrap_or_default();
        let mut cache = CACHE.write();
        if cache.len() >= MAX_MESSAGES {
            let evict: Vec<Key> = cache.keys().take(MAX_MESSAGES / 4).cloned().collect();
            for k in evict {
                cache.remove(&k);
            }
        }
        cache.insert(slot.clone(), Arc::new(images));
        drop(cache);
        if let Some(loading) = LOADING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            loading.remove(&slot);
        }
    });
}

fn limit(images: Vec<InlineImage>) -> Vec<InlineImage> {
    let mut total = 0;
    images
        .into_iter()
        .filter(|i| {
            let fits = i.data.len() <= MAX_IMAGE && total + i.data.len() <= MAX_TOTAL;
            if fits {
                total += i.data.len();
            }
            fits
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cid_references_in_any_case() {
        assert!(references_cid("<img src=\"CID:a@b\">"));
        assert!(!references_cid("<img src=\"https://x/cid.png\">"));
    }

    #[test]
    fn oversized_images_are_left_out() {
        let image = |n: usize| InlineImage {
            content_id: format!("{n}@x"),
            content_type: "image/png".into(),
            data: vec![0; n],
        };
        let kept = limit(vec![
            image(MAX_IMAGE + 1),
            image(MAX_IMAGE),
            image(MAX_IMAGE),
            image(MAX_IMAGE),
            image(10),
        ]);
        let sizes: Vec<usize> = kept.iter().map(|i| i.data.len()).collect();
        assert_eq!(sizes, vec![MAX_IMAGE, MAX_IMAGE, 10]);
    }
}
