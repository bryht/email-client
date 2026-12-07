//! 来信的附件：在邮件下面列出，点击后从本地缓存的 MIME 原文中取出，存到临时目录并用系统默认应用打开。
//!
//! 附件来自发件人，不可信：文件名去掉路径和不能用的字符后才存盘；可能直接运行程序的类型（`.exe`、
//! 脚本、快捷方式等）不打开，只打开它所在的文件夹，由用户自己决定。Windows 上存盘的文件标记为
//! 来自互联网（Mark of the Web），Office、PDF 阅读器等会以受保护视图打开。
use crate::collection::MessageKey;
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use dioxus::prelude::*;
use futures_channel::oneshot;
use mail_core::{Attachment, Email};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// 打开附件的结果，显示在附件列表下面。
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Opening,
    Opened,
    /// 可能运行程序的类型：没有打开，只打开了所在的文件夹。
    Revealed(String),
    Failed(String),
}

static STATUS: GlobalSignal<HashMap<(MessageKey, usize), Status>> = Signal::global(HashMap::new);

/// 可能直接运行程序或改动系统设置的扩展名，不交给默认应用打开。
const RISKY: &[&str] = &[
    "ade",
    "adp",
    "app",
    "appref-ms",
    "appx",
    "appxbundle",
    "application",
    "bas",
    "bat",
    "cab",
    "chm",
    "cmd",
    "com",
    "command",
    "cpl",
    "crt",
    "csh",
    "der",
    "desktop",
    "diagcab",
    "dll",
    "dmg",
    "exe",
    "gadget",
    "hlp",
    "hta",
    "inf",
    "ins",
    "iso",
    "isp",
    "its",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "library-ms",
    "lnk",
    "mad",
    "maf",
    "mag",
    "mam",
    "maq",
    "mar",
    "mas",
    "mat",
    "mau",
    "mav",
    "maw",
    "mcf",
    "mda",
    "mde",
    "mdt",
    "mdw",
    "mdz",
    "msc",
    "msh",
    "msh1",
    "msh2",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "ocx",
    "pcd",
    "pif",
    "pkg",
    "plg",
    "prf",
    "prg",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "pst",
    "py",
    "pyw",
    "reg",
    "scf",
    "scr",
    "sct",
    "settingcontent-ms",
    "sh",
    "shb",
    "shs",
    "sys",
    "terminal",
    "tmp",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vhd",
    "vhdx",
    "vsmacros",
    "vsw",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xll",
    "xnk",
];

/// 临时目录中存放打开过的附件的位置；每次打开用一个新的子目录，避免同名文件互相覆盖。
fn root() -> PathBuf {
    std::env::temp_dir().join("letterdesk").join("attachments")
}

/// 可读的文件大小：`512 B`、`12 KB`、`3.4 MB`。
pub fn format_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else if b < KB * KB * KB {
        format!("{:.1} MB", b / KB / KB)
    } else {
        format!("{:.1} GB", b / KB / KB / KB)
    }
}

/// 把发件人给的文件名变成可以安全存盘的名字：只取最后一段路径，去掉控制字符、
/// 用来伪装扩展名的方向控制字符和各系统不允许的字符，避开 Windows 的保留名。
pub fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut out: String = last
        .chars()
        .filter(|&c| {
            !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
        })
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    out = out.trim().trim_end_matches(['.', ' ']).to_owned();
    while out.starts_with('.') {
        out.remove(0);
    }
    if out.is_empty() {
        out = "attachment".to_owned();
    }
    let stem = out
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.insert(0, '_');
    }
    // 过长的名字截短，保留扩展名。
    const MAX: usize = 120;
    if out.chars().count() > MAX {
        let (base, ext) = match out.rsplit_once('.') {
            Some((b, e)) if !b.is_empty() && e.chars().count() <= 16 => {
                (b.to_owned(), format!(".{e}"))
            }
            _ => (out.clone(), String::new()),
        };
        let keep = MAX - ext.chars().count();
        out = base.chars().take(keep).collect::<String>() + &ext;
    }
    out
}

/// 这个附件存盘后打开是否可能直接运行程序。按存盘用的名字判断（例如 `a.exe. ` 存成 `a.exe`）。
pub fn is_risky(name: &str) -> bool {
    safe_file_name(name)
        .rsplit_once('.')
        .is_some_and(|(_, ext)| {
            let ext = ext.trim().to_ascii_lowercase();
            RISKY.contains(&ext.as_str())
        })
}

/// 读取一封邮件的 MIME 原文：同步的邮箱在 SQLite 中，普通 `.eml` 目录直接读文件。
pub(crate) fn read_raw(dir: &Path, id: &str) -> Result<Vec<u8>, String> {
    let file = format!("{id}.eml");
    match mail_store::read_message(dir, &file) {
        Ok(Some(raw)) => return Ok(raw),
        Ok(None) => {}
        Err(e) => return Err(e.to_string()),
    }
    let path = dir.join(&file);
    if path.parent() == Some(dir) && path.is_file() {
        return std::fs::read(&path).map_err(|e| e.to_string());
    }
    Err(tr(
        "本地邮箱中找不到这封邮件，可能已被删除",
        "The message is not in the local mailbox; it may have been deleted",
    )
    .into())
}

/// 删除几天前打开过的附件，免得临时目录越积越多。
fn remove_old(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let cutoff = SystemTime::now() - Duration::from_secs(3 * 24 * 3600);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < cutoff);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// 把附件写入临时目录，返回文件路径。
fn save(raw: &[u8], index: usize, name: &str) -> Result<PathBuf, String> {
    let data = Email::attachment_data(raw, index).ok_or(tr(
        "邮件中找不到这个附件",
        "The attachment could not be found in the message",
    ))?;
    let root = root();
    remove_old(&root);
    let dir = root.join(&uuid::Uuid::new_v4().simple().to_string()[..12]);
    std::fs::create_dir_all(&dir)
        .map_err(|e| t!("无法创建目录：{e}", "Could not create the folder: {e}"))?;
    let path = dir.join(safe_file_name(name));
    std::fs::write(&path, data)
        .map_err(|e| t!("无法保存附件：{e}", "Could not save the attachment: {e}"))?;
    mark_from_internet(&path);
    Ok(path)
}

/// Windows：写入 `Zone.Identifier`，让打开它的程序知道文件来自互联网。
#[cfg(windows)]
fn mark_from_internet(path: &Path) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(windows))]
fn mark_from_internet(_path: &Path) {}

/// 在后台取出并打开第 `index` 个附件，结果写回全局，附件列表据此显示提示。
pub fn open(key: MessageKey, dir: Option<PathBuf>, index: usize, attachment: Attachment) {
    let slot = (key.clone(), index);
    if STATUS.peek().get(&slot) == Some(&Status::Opening) {
        return;
    }
    STATUS.write().insert(slot.clone(), Status::Opening);
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let dir = dir.ok_or(tr(
                "这封邮件不在本地邮箱中，无法打开附件",
                "This message is not in a local mailbox, so its attachments cannot be opened",
            ))?;
            let raw = read_raw(&dir, &key.id)?;
            let path = save(&raw, index, &attachment.name)?;
            if is_risky(&attachment.name) {
                let folder = path.parent().unwrap_or(&path).to_owned();
                crate::event::open_with_default_app(&folder)?;
                Ok(Status::Revealed(folder.display().to_string()))
            } else {
                crate::event::open_with_default_app(&path)?;
                Ok(Status::Opened)
            }
        })();
        let _ = tx.send(result.unwrap_or_else(Status::Failed));
    });
    dioxus::core::spawn_forever(async move {
        let status = rx.await.unwrap_or_else(|_| {
            Status::Failed(
                tr(
                    "后台任务意外结束",
                    "The background task stopped unexpectedly",
                )
                .into(),
            )
        });
        STATUS.write().insert(slot, status);
    });
}

fn status(key: &MessageKey, index: usize) -> Option<Status> {
    STATUS.read().get(&(key.clone(), index)).cloned()
}

/// 邮件下面的附件列表。`message` 为空（例如单独打开的 `.eml` 文件）时只列出，不能打开。
#[component]
pub fn AttachmentList(
    attachments: Vec<Attachment>,
    message: Option<MessageKey>,
    dir: Option<PathBuf>,
) -> Element {
    // 正文中显示的内嵌图片不再列为附件。序号仍按原信中的顺序，打开时据此取出内容。
    let shown: Vec<(usize, Attachment)> = attachments
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, a)| !a.inline)
        .collect();
    if shown.is_empty() {
        return rsx! {};
    }
    let notes: Vec<(String, Status)> = message
        .as_ref()
        .map(|key| {
            shown
                .iter()
                .filter_map(|(i, a)| status(key, *i).map(|s| (safe_file_name(&a.name), s)))
                .filter(|(_, s)| !matches!(s, Status::Opened))
                .collect()
        })
        .unwrap_or_default();
    let summary = match shown.len() {
        1 => tr("1 个附件", "1 attachment").to_owned(),
        n => t!("{n} 个附件", "{n} attachments"),
    };
    rsx! {
        div { class: "msg-attachments", role: "group", aria_label: "{summary}",
            onclick: move |event| event.stop_propagation(),
            div { class: "attachment-chips",
                for (i, a) in shown {
                    {
                        let key = message.clone();
                        let dir = dir.clone();
                        let opening = key.as_ref().and_then(|k| status(k, i)) == Some(Status::Opening);
                        let size = format_size(a.size);
                        // 显示存盘用的名字：去掉了路径和用来伪装扩展名的方向控制字符。
                        let name = safe_file_name(&a.name);
                        let label = t!("打开附件 {} ({})", "Open attachment {} ({})", name, size);
                        let title = if is_risky(&a.name) {
                            t!("{}\n此类文件可能运行程序，点击后只打开它所在的文件夹。", "{}\nFiles of this type can run programs. Clicking opens the folder that contains it instead.", name)
                        } else {
                            t!("{}\n用默认应用打开", "{}\nOpen in the default app", name)
                        };
                        rsx! {
                            button { key: "{i}", class: "attachment-chip", disabled: key.is_none() || opening,
                                title: "{title}", aria_label: "{label}",
                                onclick: move |event| {
                                    event.stop_propagation();
                                    if let Some(k) = key.clone() {
                                        open(k, dir.clone(), i, a.clone());
                                    }
                                },
                                Glyph { icon: Icon::Attachment }
                                span { class: "attachment-name", "{name}" }
                                span { class: "attachment-size",
                                    if opening { {tr("正在打开…", "Opening…")} } else { "{size}" }
                                }
                            }
                        }
                    }
                }
            }
            for (name, s) in notes {
                match s {
                    Status::Failed(err) => rsx! {
                        div { class: "ai-error attachment-note", role: "alert",
                            {t!("无法打开“{name}”：{err}", "Could not open “{name}”: {err}")}
                        }
                    },
                    Status::Revealed(folder) => rsx! {
                        div { class: "ai-note attachment-note", role: "status",
                            {t!("“{name}”可能运行程序，没有直接打开。已打开它所在的文件夹：{folder}", "“{name}” could run a program, so it was not opened. Its folder was opened instead: {folder}")}
                        }
                    },
                    _ => rsx! {},
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_readable() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1 KB");
        assert_eq!(format_size(12 * 1024 + 300), "12 KB");
        assert_eq!(format_size(3 * 1024 * 1024 + 400 * 1024), "3.4 MB");
    }

    #[test]
    fn file_names_cannot_escape_or_disguise() {
        assert_eq!(safe_file_name("plan.pdf"), "plan.pdf");
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("C:\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_file_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("report.pdf. . "), "report.pdf");
        assert_eq!(safe_file_name("..."), "attachment");
        assert_eq!(safe_file_name(""), "attachment");
        assert_eq!(safe_file_name(".hidden"), "hidden");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("com1"), "_com1");
        assert_eq!(safe_file_name("console.txt"), "console.txt");
        assert_eq!(safe_file_name("合同 v2.docx"), "合同 v2.docx");
        let long = format!("{}.pdf", "x".repeat(300));
        let short = safe_file_name(&long);
        assert_eq!(short.chars().count(), 120);
        assert!(short.ends_with(".pdf"));
    }

    #[test]
    fn executables_and_scripts_are_risky() {
        for name in [
            "setup.exe",
            "run.BAT",
            "x.js",
            "shortcut.lnk",
            "a.pdf.scr",
            "launch.desktop",
        ] {
            assert!(is_risky(name), "{name}");
        }
        for name in [
            "plan.pdf",
            "photo.JPG",
            "notes.txt",
            "deck.pptx",
            "README",
            "archive.zip",
        ] {
            assert!(!is_risky(name), "{name}");
        }
    }

    #[test]
    fn opens_attachment_from_eml_folder() {
        let dir = tempfile::tempdir().unwrap();
        let raw = b"From: Maya <maya@example.com>\r\nSubject: Plan\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n--B\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"../plan.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n--B--\r\n";
        std::fs::write(dir.path().join("m1.eml"), raw).unwrap();
        let read = read_raw(dir.path(), "m1").unwrap();
        assert_eq!(read, raw);
        let email = Email::parse(&read).unwrap();
        assert_eq!(email.attachments[0].name, "../plan.pdf");
        let path = save(&read, 0, &email.attachments[0].name).unwrap();
        assert_eq!(path.file_name().unwrap(), "plan.pdf");
        assert!(path.starts_with(root()));
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.4");
        assert!(read_raw(dir.path(), "missing").is_err());
        assert!(read_raw(dir.path(), "../m1").is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
