//! 将邮箱草稿与原信关联，在用户同步邮箱时交换本地和远端版本。
use crate::lang::tr;
use crate::{mail_html, reply};
use mail_core::Email;
use mail_store::compose::{self as new_drafts, NewDraft, PublishedNew, RemoteNew};
use mail_store::drafts::{self, LocalDraft, Published, RemoteDraft};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::compose::{ReplyDraft, reply_subject};
use mail_sync::credentials::SecretStore;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default)]
struct Snapshot {
    /// 草稿以外的全部邮件，包括文件夹区中的（回信草稿的原信可能已被归档）。
    messages: Vec<(Email, String)>,
    /// 归档、垃圾邮件和已删除中的邮件，按标识。
    filed: BTreeMap<String, mail_store::SpecialFolder>,
    remote: BTreeMap<String, RemoteDraft>,
    blocked: BTreeSet<String>,
    skipped: BTreeSet<String>,
    /// 可在 Letterdesk 编辑的新邮件和转发草稿，按服务端键。
    new_remote: BTreeMap<String, RemoteNew>,
    /// 无法完整编辑的新邮件草稿（密送、多个正文、无法还原的附件）。
    new_blocked: BTreeSet<String>,
}

impl Snapshot {
    fn read(dir: &Path, account: &AccountConfig) -> Result<Self, String> {
        let mut snapshot = Self::default();
        let mut candidates = Vec::new();
        mail_store::visit_placed(dir, |key, raw, place| {
            let id = key.strip_suffix(".eml").unwrap_or(&key).to_owned();
            match place {
                mail_store::Place::Draft(location) => candidates.push((id, raw, location.clone())),
                place => {
                    if let Ok(email) = Email::parse(&raw) {
                        if let mail_store::Place::Filed(folder) = place {
                            snapshot.filed.insert(id.clone(), folder);
                        }
                        snapshot.messages.push((email, id));
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
        let mut originals = BTreeMap::<&str, Vec<&(Email, String)>>::new();
        for pair in &snapshot.messages {
            if let Some(mid) = pair.0.message_id.as_deref() {
                originals.entry(mid).or_default().push(pair);
            }
        }
        for (key, raw, location) in candidates {
            snapshot.skipped.insert(key.clone());
            let Some(mime) = mail_parser::MessageParser::default().parse(&raw) else {
                continue;
            };
            // 新邮件（没有 In-Reply-To）和转发（引用唯一一封本地原信）按新邮件草稿处理。
            let forward_of = mime.in_reply_to().as_text_list().and_then(|ids| {
                let email = Email::parse(&raw).ok()?;
                if !conversation::is_forward(&email) {
                    return None;
                }
                let found: Vec<_> = ids
                    .iter()
                    .flat_map(|mid| originals.get(mid.as_ref()).into_iter().flatten())
                    .collect();
                match found.as_slice() {
                    [original] => Some(original.1.clone()),
                    _ => None,
                }
            });
            if mime.in_reply_to().as_text_list().is_none() || forward_of.is_some() {
                snapshot.skipped.remove(&key);
                let Ok(email) = Email::parse(&raw) else {
                    snapshot.new_blocked.insert(key);
                    continue;
                };
                // Outlook 发送的是服务端草稿本身，附件留在服务端；Gmail 只能还原转发原信的附件。
                // 正文中粘贴的图片随正文还原，不算附件。
                let attachments_ok = email.attachments.iter().all(|a| a.inline)
                    || matches!(account, AccountConfig::Outlook { .. })
                    || forward_of.is_some();
                if email.from.address.is_empty()
                    || mime.bcc().is_some()
                    || mime.text_body_count() > 1
                    || mime.html_body_count() > 1
                    || !attachments_ok
                {
                    snapshot.new_blocked.insert(key);
                    continue;
                }
                snapshot.new_remote.insert(
                    key.clone(),
                    RemoteNew {
                        message_id: email.message_id.clone(),
                        location,
                        anchor: mime
                            .header_raw(mail_sync::compose::DRAFT_ANCHOR)
                            .map(|v| v.trim().to_owned())
                            .filter(|v| mail_sync::compose::valid_anchor(v)),
                        key,
                        content: NewDraft {
                            sender: (!email.from.address.eq_ignore_ascii_case(account.address()))
                                .then(|| email.from.address.clone()),
                            to: reply::format_list(&email.to),
                            cc: reply::format_list(&email.cc),
                            subject: email.subject.clone(),
                            html: draft_html(&email, &raw),
                            forward: forward_of,
                        },
                    },
                );
                continue;
            }
            let Some(parents) = mime.in_reply_to().as_text_list() else {
                continue;
            };
            let parents: Vec<_> = parents
                .iter()
                .flat_map(|mid| originals.get(mid.as_ref()).into_iter().flatten().copied())
                .collect();
            let [parent] = parents.as_slice() else {
                snapshot.blocked.extend(parents.iter().map(|p| p.1.clone()));
                continue;
            };
            let id = &parent.1;
            let Ok(email) = Email::parse(&raw) else {
                snapshot.blocked.insert(id.clone());
                continue;
            };
            if email.from.address.is_empty()
                || mime.bcc().is_some()
                || email.attachments.iter().any(|a| !a.inline)
                || mime.text_body_count() > 1
                || mime.html_body_count() > 1
                || email.subject != reply_subject(&parent.0.subject)
                || email.in_reply_to.len() != 1
                || snapshot.remote.contains_key(id)
            {
                snapshot.blocked.insert(id.clone());
                continue;
            }
            snapshot.skipped.remove(&key);
            snapshot.remote.insert(
                id.clone(),
                RemoteDraft {
                    location,
                    key,
                    message_id: email.message_id.clone(),
                    content: LocalDraft {
                        sender: (!email.from.address.eq_ignore_ascii_case(account.address()))
                            .then(|| email.from.address.clone()),
                        to: reply::format_list(&email.to),
                        cc: reply::format_list(&email.cc),
                        html: draft_html(&email, &raw),
                    },
                },
            );
        }
        // 重复 Message-ID 也使新建远端草稿的归属不确定。
        for pair in originals.values().filter(|pairs| pairs.len() > 1).flatten() {
            snapshot.blocked.insert(pair.1.clone());
        }
        Ok(snapshot)
    }

    fn reconcile(
        &self,
        dir: &Path,
        published: &BTreeMap<String, Published>,
    ) -> Result<usize, String> {
        drafts::reconcile(dir, &self.remote, &self.blocked, &self.skipped, published)
            .map_err(|e| e.to_string())
    }
}

/// 邮箱草稿的正文在写信框中的样子：内嵌图片（`cid:`）还原成粘贴时的 `data:` 图片。
fn draft_html(email: &Email, raw: &[u8]) -> String {
    let body = email.html.trim_end_matches(['\r', '\n']);
    let images = if email.attachments.iter().any(|a| a.inline) {
        mail_core::inline::inline_images(raw)
    } else {
        Vec::new()
    };
    mail_html::clean_composer_html(&mail_core::inline::embed_inline_images(body, &images))
}

/// 新邮件草稿的发信内容。没有收件人的草稿只保存在本机，返回 None。
fn outgoing_new(value: &NewDraft) -> Result<Option<ReplyDraft>, String> {
    let html = mail_html::clean_composer_html(&value.html);
    let to = reply::parse_list(&value.to)?;
    let cc = reply::parse_list(&value.cc)?;
    if to.is_empty() && cc.is_empty() {
        return Ok(None);
    }
    Ok(Some(ReplyDraft {
        sender: value.sender.clone(),
        to,
        cc,
        text: mail_html::html_to_text(&html),
        html,
    }))
}

/// 转发要用到的原信：解析结果、MIME 原文和标识。
pub type ForwardSource = (Email, Vec<u8>, String);

pub fn forward_source(dir: &Path, id: &str) -> Result<ForwardSource, String> {
    let raw = mail_store::read_message(dir, &format!("{id}.eml"))
        .map_err(|e| e.to_string())?
        .ok_or(tr(
            "本地邮箱中找不到原信，可能已被删除",
            "The original message is not in the local mailbox; it may have been deleted",
        ))?;
    let email = Email::parse(&raw).map_err(|e| e.to_string())?;
    Ok((email, raw, id.to_owned()))
}

fn as_forward(source: &Option<ForwardSource>) -> Option<mail_sync::account::Forward<'_>> {
    source
        .as_ref()
        .map(|(original, raw, id)| mail_sync::account::Forward { original, id, raw })
}

/// 发出一封新邮件或转发。已同步到邮箱的草稿先核对服务端版本：Outlook 发送同一封服务端草稿，
/// Gmail 照常发出，下次同步清理邮箱中的草稿。
#[allow(clippy::too_many_arguments)]
pub fn send_new(
    account: &AccountConfig,
    store: &dyn SecretStore,
    dir: Option<&Path>,
    id: &str,
    from_name: Option<&str>,
    subject: &str,
    draft: &ReplyDraft,
    forward: Option<ForwardSource>,
    retry: Option<&mail_sync::send::SendReport>,
) -> Result<mail_sync::send::SendReport, mail_sync::SyncError> {
    let protocol = mail_sync::SyncError::Protocol;
    let base = match (dir, retry) {
        (Some(dir), None) => new_drafts::baseline(dir, id).map_err(|e| protocol(e.to_string()))?,
        _ => None,
    };
    if let (Some(dir), Some(base)) = (dir, &base) {
        account.sync(store, dir)?;
        let now = Snapshot::read(dir, account).map_err(protocol)?;
        if now.new_remote.get(&base.key) != Some(base) {
            return Err(protocol(
                tr("邮箱草稿已改变，请先点击“同步”并核对要发送的版本", "The draft changed in the mailbox. Click Sync first and check which version to send").into(),
            ));
        }
        if matches!(account, AccountConfig::Outlook { .. }) {
            return account.send_saved_new_outlook(store, base, subject, draft);
        }
    }
    account.send_new(
        store,
        from_name,
        subject,
        draft,
        as_forward(&forward).as_ref(),
        retry,
    )
}

pub struct SyncResult {
    /// 组成按人列表的邮件。
    pub messages: Vec<(Email, String)>,
    /// 文件夹区中的邮件。
    pub filed: crate::collection::FiledBatch,
    /// 需要用户留意的问题；同步顺利时为空。
    pub status: Option<String>,
}

fn outgoing(value: &LocalDraft) -> Result<ReplyDraft, String> {
    let html = mail_html::clean_composer_html(&value.html);
    let to = reply::parse_list(&value.to)?;
    let cc = reply::parse_list(&value.cc)?;
    if to.is_empty() && cc.is_empty() {
        return Err(tr("草稿尚未填写收件人", "The draft has no recipients yet").into());
    }
    Ok(ReplyDraft {
        sender: value.sender.clone(),
        to,
        cc,
        text: mail_html::html_to_text(&html),
        html,
    })
}

fn check_before_send(
    account: &AccountConfig,
    store: &dyn SecretStore,
    dir: &Path,
    parent: &str,
) -> Result<Option<RemoteDraft>, String> {
    let Some(base) = drafts::baseline(dir, parent).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    account.sync(store, dir).map_err(|e| e.to_string())?;
    let now = Snapshot::read(dir, account)?;
    if now.blocked.contains(parent) || now.remote.get(parent) != Some(&base) {
        return Err(tr(
            "邮箱草稿已改变，请先点击“同步”并核对要发送的版本",
            "The draft changed in the mailbox. Click Sync first and check which version to send",
        )
        .into());
    }
    Ok(Some(base))
}

pub fn send(
    account: &AccountConfig,
    store: &dyn SecretStore,
    dir: Option<&Path>,
    original: &Email,
    parent: &str,
    name: Option<&str>,
    draft: &ReplyDraft,
) -> Result<(mail_sync::send::SendReport, Option<RemoteDraft>), mail_sync::SyncError> {
    let remote = dir
        .map(|dir| check_before_send(account, store, dir, parent))
        .transpose()
        .map_err(mail_sync::SyncError::Protocol)?
        .flatten();
    let report = match (&remote, account) {
        (Some(saved), AccountConfig::Outlook { .. }) => {
            account.send_saved_outlook(store, saved, draft)?
        }
        _ => account.reply(store, original, parent, name, draft)?,
    };
    Ok((report, remote))
}

pub fn sync(
    account: &AccountConfig,
    store: &dyn SecretStore,
    dir: &Path,
    login: LoginMode,
) -> Result<SyncResult, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // 窗口间串行执行远端读改写，本地输入仍可写入独立的草稿数据库。
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("draft-sync.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|e| t!("无法开始草稿同步：{e}", "Cannot start syncing drafts: {e}"))?;
    let mut connection = account
        .connection(store, login)
        .map_err(|e| e.to_string())?;
    connection.sync(dir, true).map_err(|e| e.to_string())?;
    let mut snapshot = Snapshot::read(dir, account)?;
    let mut copies = snapshot.reconcile(dir, &BTreeMap::new())?;
    let local = drafts::load(dir).map_err(|e| e.to_string())?;
    let sent = drafts::sent_versions(dir).map_err(|e| e.to_string())?;
    let mut published = BTreeMap::new();
    let mut writes = 0;
    let mut errors = Vec::new();
    for (email, parent) in &snapshot.messages {
        if email.message_id.is_none() || snapshot.blocked.contains(parent) {
            continue;
        }
        let target = snapshot.remote.get(parent);
        let value = local.get(parent);
        let draft = match value {
            Some(value) if Some(value) != target.map(|r| &r.content) => match outgoing(value) {
                Ok(d) => Some(d),
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            },
            None if target.is_some() && sent.get(parent) == target => None,
            _ => continue,
        };
        match connection.write_reply_draft(dir, email, parent, target, draft.as_ref()) {
            Ok(revision) => {
                writes += 1;
                if let (Some(revision), Some(value)) = (revision, value) {
                    published.insert(
                        parent.clone(),
                        Published {
                            revision,
                            sent_content: value.clone(),
                        },
                    );
                }
            }
            Err(e) => errors.push(e.to_string()),
        }
    }
    // 新邮件和转发草稿：先采用服务端的变化，再写入本地的修改。
    copies += new_drafts::reconcile(dir, &snapshot.new_remote, &BTreeMap::new())
        .map_err(|e| e.to_string())?;
    let mut published_new = BTreeMap::new();
    for (id, base, local) in new_drafts::pending(dir).map_err(|e| e.to_string())? {
        let (draft, forward) = match &local {
            Some(value) => match outgoing_new(value) {
                Ok(None) => continue,
                Ok(Some(draft)) => {
                    let forward = value
                        .forward
                        .as_deref()
                        .map(|original| forward_source(dir, original))
                        .transpose();
                    match forward {
                        Ok(forward) => (Some(draft), forward),
                        Err(e) => {
                            errors.push(e);
                            continue;
                        }
                    }
                }
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            },
            None => (None, None),
        };
        let subject = local.as_ref().map(|l| l.subject.as_str()).unwrap_or("");
        match connection.write_new_draft(
            dir,
            &id,
            base.as_ref(),
            subject,
            draft.as_ref(),
            as_forward(&forward).as_ref(),
        ) {
            Ok(revision) => {
                writes += 1;
                if let (Some(revision), Some(value)) = (revision, local) {
                    published_new.insert(
                        id,
                        PublishedNew {
                            revision,
                            sent_content: value,
                        },
                    );
                }
            }
            Err(e) => errors.push(e.to_string()),
        }
    }
    if writes > 0 {
        connection.sync(dir, false).map_err(|e| {
            t!(
                "已写入 {writes} 份邮箱草稿，等待下次同步核对：{e}",
                "Wrote {writes} drafts to the mailbox; they will be checked on the next sync: {e}"
            )
        })?;
        snapshot = Snapshot::read(dir, account)?;
        copies += snapshot.reconcile(dir, &published)?;
        copies += new_drafts::reconcile(dir, &snapshot.new_remote, &published_new)
            .map_err(|e| e.to_string())?;
    }
    // 同步顺利时不显示状态；只报告需要用户留意的情况。草稿只能在邮箱中编辑属于常态，不算问题。
    let mut problems = Vec::new();
    if copies > 0 {
        problems.push(t!(
            "已保留 {copies} 份本地副本",
            "Kept {copies} local copies"
        ));
    }
    if let Some(error) = errors.first() {
        problems.push(t!(
            "{} 份草稿未同步：{error}",
            "{} drafts not synced: {error}",
            errors.len()
        ));
    }
    let status = (!problems.is_empty()).then(|| problems.join(tr("；", "; ")));
    // Outlook 和 Google 账号顺便刷新日历缓存；失败（例如较早登录的账号没有日历权限）不影响邮件同步，
    // 打开 Calendar 时会显示原因。
    let _ = connection.sync_calendar(dir);
    let (mut messages, mut filed) = (Vec::new(), Vec::new());
    for (email, id) in snapshot.messages {
        match snapshot.filed.get(&id) {
            Some(folder) => filed.push((*folder, email, id)),
            None => messages.push((email, id)),
        }
    }
    Ok(SyncResult {
        messages,
        filed,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_sync::credentials::{MemoryStore, save_gmail_password, save_outlook_tokens};
    use mail_sync::oauth::{OutlookConfig, begin_login};
    use mock_servers::{APP_PASSWORD, CLIENT_ID, Folder, Mailbox, graph, imap, smtp};
    use std::time::Duration;

    const ADDRESS: &str = "lin@example.com";
    const ALIAS: &str = "team@example.com";

    fn synced(account: &AccountConfig, store: &MemoryStore, dir: &Path) -> SyncResult {
        let result = sync(account, store, dir, LoginMode::SavedOnly).unwrap();
        let status = result.status.as_deref().unwrap_or_default();
        assert!(!status.contains("not synced"), "{status}");
        result
    }

    fn exchange(account: &AccountConfig, store: &MemoryStore, mb: &Mailbox) {
        let raw=b"From: maya@example.com\r\nTo: lin@example.com\r\nSubject: Pilot\r\nMessage-ID: <pilot@test>\r\n\r\nWhen?";
        mb.deliver(raw.to_vec()).unwrap();
        let computer = tempfile::tempdir().unwrap();
        let phone = tempfile::tempdir().unwrap();
        let dir = computer.path();
        let first = synced(account, store, dir);
        let (original, parent) = &first.messages[0];
        let edit = |body: &str| LocalDraft {
            sender: Some(ALIAS.into()),
            to: "maya@example.com".into(),
            cc: "copy@example.com".into(),
            html: mail_html::signed_body(
                &format!("<p>{body}</p>"),
                &mail_html::signature_html("Lin & Co."),
            ),
        };
        let draft = edit("First revision");
        drafts::save(dir, parent, None, Some(&draft)).unwrap();
        synced(account, store, dir);
        let remote_count = || {
            mb.snapshot()
                .0
                .iter()
                .filter(|m| !m.deleted && m.folder == Folder::Drafts)
                .count()
        };
        assert_eq!(remote_count(), 1);
        let other = synced(account, store, phone.path());
        assert_eq!(other.messages.len(), 1);
        let first_remote = drafts::baseline(dir, parent).unwrap().unwrap();
        let mobile = drafts::load(phone.path()).unwrap().remove(parent).unwrap();
        assert_eq!(mobile.html, draft.html);
        assert_eq!(mobile.sender, draft.sender);
        assert!(mobile.cc.contains("copy@example.com"));
        let local = drafts::load(dir).unwrap().remove(parent).unwrap();
        assert!(drafts::copies(dir, parent).unwrap().is_empty());
        let divergent = edit("Unsynced desktop");
        drafts::save(dir, parent, Some(&local), Some(&divergent)).unwrap();
        drafts::save(
            phone.path(),
            parent,
            Some(&mobile),
            Some(&edit("Mobile version")),
        )
        .unwrap();
        synced(account, store, phone.path());
        assert_eq!(remote_count(), 1);
        assert!(check_before_send(account, store, dir, parent).is_err());
        // 写入前读到的老版本不能用于覆盖或清理新版本。
        assert!(
            account
                .write_reply_draft(store, dir, original, parent, Some(&first_remote), None)
                .is_err()
        );
        assert_eq!(remote_count(), 1);
        let result = synced(account, store, dir);
        assert!(
            result
                .status
                .as_deref()
                .unwrap_or_default()
                .contains("Kept 1 local copies"),
            "{:?}",
            result.status
        );
        let canonical = drafts::load(dir).unwrap().remove(parent).unwrap();
        assert_eq!(canonical.html, edit("Mobile version").html);
        let copies = drafts::copies(dir, parent).unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].1, divergent);
        let chosen = drafts::restore_copy(dir, parent, copies[0].0, Some(&canonical)).unwrap();
        synced(account, store, dir);
        assert_eq!(drafts::copies(dir, parent).unwrap().len(), 1);
        check_before_send(account, store, dir, parent).unwrap();
        let (report, sent_version) = send(
            account,
            store,
            Some(dir),
            original,
            parent,
            None,
            &outgoing(&chosen).unwrap(),
        )
        .unwrap();
        assert!(report.status.is_sent());
        if matches!(account, AccountConfig::Outlook { .. }) {
            assert_eq!(report.draft_id.as_ref(), Some(&first_remote.key));
        }
        let current = drafts::load(dir).unwrap().remove(parent).unwrap();
        drafts::sent(dir, parent, Some(&current), sent_version.as_ref()).unwrap();
        synced(account, store, dir);
        assert_eq!(remote_count(), 0);
        assert!(drafts::load(dir).unwrap().is_empty());
        assert_eq!(
            mb.snapshot()
                .0
                .iter()
                .filter(|m| m.folder == Folder::Sent && !m.deleted)
                .count(),
            1
        );
        let sent = mb
            .snapshot()
            .0
            .into_iter()
            .find(|m| m.folder == Folder::Sent && !m.deleted)
            .unwrap();
        assert_eq!(sent.email.from.address, ALIAS);
        assert_eq!(
            mail_html::html_to_text(&sent.email.html)
                .matches("Lin & Co.")
                .count(),
            1
        );
        synced(account, store, phone.path());
        assert!(drafts::load(phone.path()).unwrap().is_empty());
    }

    /// 新邮件与转发草稿在两台设备之间经邮箱草稿箱交换。
    fn new_exchange(account: &AccountConfig, store: &MemoryStore, mb: &Mailbox) {
        let raw = b"From: dana@example.com\r\nTo: lin@example.com\r\nSubject: Report\r\nMessage-ID: <report@test>\r\n\r\nNumbers";
        mb.deliver(raw.to_vec()).unwrap();
        let computer = tempfile::tempdir().unwrap();
        let phone = tempfile::tempdir().unwrap();
        let dir = computer.path();
        let remote_drafts = || {
            mb.snapshot()
                .0
                .into_iter()
                .filter(|m| !m.deleted && m.folder == Folder::Drafts)
                .map(|m| m.email)
                .collect::<Vec<_>>()
        };
        let before = remote_drafts().len();
        let first = synced(account, store, dir);
        let report = first
            .messages
            .iter()
            .find(|(e, _)| e.subject == "Report")
            .unwrap()
            .1
            .clone();
        let plan = NewDraft {
            sender: Some(ALIAS.into()),
            to: "maya@example.com".into(),
            subject: "Plan".into(),
            html: "<p>v1</p>".into(),
            ..Default::default()
        };
        let unaddressed = NewDraft {
            subject: "Later".into(),
            ..Default::default()
        };
        let forward = NewDraft {
            sender: Some(ALIAS.into()),
            to: "erin@example.com".into(),
            subject: "Fwd: Report".into(),
            html: "<p>FYI</p>".into(),
            forward: Some(report.clone()),
            ..Default::default()
        };
        new_drafts::save(dir, "plan", None, Some(&plan)).unwrap();
        new_drafts::save(dir, "later", None, Some(&unaddressed)).unwrap();
        new_drafts::save(dir, "fwd", None, Some(&forward)).unwrap();
        synced(account, store, dir);
        // 没有收件人的草稿留在本机；另外两份写入草稿箱。
        assert_eq!(remote_drafts().len(), before + 2);
        assert!(remote_drafts().iter().any(|e| e.subject == "Fwd: Report"
            && e.from.address == ALIAS
            && e.in_reply_to == vec!["report@test".to_owned()]));
        assert_eq!(
            new_drafts::pending(dir).unwrap().len(),
            1,
            "只剩没有收件人的草稿"
        );

        // 第二台设备尚未配置这个别名，仍能恢复草稿并切回主地址。
        let phone_account = account.clone().with_aliases(&[]);
        let other = synced(&phone_account, store, phone.path());
        assert!(other.status.is_none(), "{:?}", other.status);
        let imported = new_drafts::list(phone.path()).unwrap();
        let (phone_plan, phone_value) = imported
            .iter()
            .find(|(_, d)| d.subject == "Plan")
            .cloned()
            .unwrap();
        assert_eq!(phone_value.sender, plan.sender);
        let unconfigured = outgoing_new(&phone_value).unwrap().unwrap();
        let err = phone_account
            .send_new(store, None, "Plan", &unconfigured, None, None)
            .unwrap_err();
        assert!(err.to_string().contains(ALIAS));
        assert_eq!(phone_value.html, "<p>v1</p>");
        assert!(
            imported
                .iter()
                .any(|(_, d)| d.forward.as_deref() == Some(report.as_str()))
        );

        // 手机改主题，电脑同时改正文：电脑采用邮箱版本并另存本地副本。
        let mobile = NewDraft {
            sender: None,
            subject: "Plan v2".into(),
            ..phone_value.clone()
        };
        new_drafts::save(phone.path(), &phone_plan, Some(&phone_value), Some(&mobile)).unwrap();
        synced(&phone_account, store, phone.path());
        let local = new_drafts::list(dir)
            .unwrap()
            .into_iter()
            .find(|(id, _)| id == "plan")
            .unwrap()
            .1;
        let desktop = NewDraft {
            html: "<p>desktop</p>".into(),
            ..local.clone()
        };
        new_drafts::save(dir, "plan", Some(&local), Some(&desktop)).unwrap();
        let result = synced(account, store, dir);
        assert!(
            result
                .status
                .as_deref()
                .unwrap_or_default()
                .contains("Kept 1 local copies"),
            "{:?}",
            result.status
        );
        let drafts = new_drafts::list(dir).unwrap();
        let canonical = drafts
            .iter()
            .find(|(id, _)| id == "plan")
            .unwrap()
            .1
            .clone();
        assert_eq!(canonical.sender, None);
        assert_eq!(canonical.subject, "Plan v2");
        let (copy_id, copy) = drafts
            .iter()
            .find(|(_, d)| d.html == "<p>desktop</p>")
            .cloned()
            .unwrap();
        new_drafts::save(dir, &copy_id, Some(&copy), None).unwrap();

        // 发出已同步的草稿：Outlook 发送服务端草稿本身，Gmail 发出后下次同步清理草稿箱。
        let draft = outgoing_new(&canonical).unwrap().unwrap();
        let report_sent = send_new(
            account,
            store,
            Some(dir),
            "plan",
            None,
            "Plan v2",
            &draft,
            None,
            None,
        )
        .unwrap();
        assert!(report_sent.status.is_sent());
        new_drafts::save(dir, "plan", Some(&canonical), None).unwrap();
        synced(account, store, dir);
        assert!(
            !remote_drafts()
                .iter()
                .any(|e| e.subject.starts_with("Plan"))
        );
        let sent: Vec<_> = mb
            .snapshot()
            .0
            .into_iter()
            .filter(|m| !m.deleted && m.folder == Folder::Sent && m.email.subject == "Plan v2")
            .collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].email.from.address, ADDRESS);
        synced(&phone_account, store, phone.path());
        assert!(
            !new_drafts::list(phone.path())
                .unwrap()
                .iter()
                .any(|(_, d)| d.subject.starts_with("Plan"))
        );

        // 手机放弃转发草稿后，电脑同步时一并删除。
        let (fwd_id, fwd) = new_drafts::list(phone.path())
            .unwrap()
            .into_iter()
            .find(|(_, d)| d.forward.is_some())
            .unwrap();
        new_drafts::save(phone.path(), &fwd_id, Some(&fwd), None).unwrap();
        synced(&phone_account, store, phone.path());
        assert!(!remote_drafts().iter().any(|e| e.subject == "Fwd: Report"));
        synced(account, store, dir);
        assert_eq!(
            new_drafts::list(dir).unwrap(),
            vec![("later".to_owned(), unaddressed)]
        );
    }

    #[test]
    fn gmail_drafts_across_two_mailboxes() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
            google_oauth: false,
            aliases: vec![ALIAS.into()],
            address: ADDRESS.into(),
            mock: Some(format!("127.0.0.1:{}:{}", imap.port, smtp.port)),
            days: Some(0),
        };
        let store = MemoryStore::default();
        save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
        exchange(&account, &store, &mb);
        new_exchange(&account, &store, &mb);
    }

    #[test]
    fn filed_mail_stays_out_of_the_people_list_but_keeps_its_reply_draft() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
            google_oauth: false,
            aliases: Vec::new(),
            address: ADDRESS.into(),
            mock: Some(format!("127.0.0.1:{}:1", imap.port)),
            days: Some(0),
        };
        let store = MemoryStore::default();
        save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
        let raw = |subject: &str| {
            format!("From: maya@example.com\r\nTo: {ADDRESS}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@test>\r\n\r\nhello").into_bytes()
        };
        mb.deliver(raw("Kept")).unwrap();
        let archived = mb.deliver(raw("Archived")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let first = synced(&account, &store, dir);
        assert_eq!(first.messages.len(), 2);
        let parent = first
            .messages
            .iter()
            .find(|(e, _)| e.subject == "Archived")
            .unwrap()
            .1
            .clone();
        let draft = LocalDraft {
            sender: None,
            to: "maya@example.com".into(),
            cc: String::new(),
            html: "<p>Reply after archiving</p>".into(),
        };
        drafts::save(dir, &parent, None, Some(&draft)).unwrap();
        mb.relocate(archived, Folder::Archive);
        let result = synced(&account, &store, dir);
        let subjects: Vec<_> = result.messages.iter().map(|(e, _)| &e.subject).collect();
        assert_eq!(subjects, ["Kept"]);
        assert_eq!(result.filed.len(), 1);
        let (folder, email, id) = &result.filed[0];
        assert_eq!(
            (*folder, email.subject.as_str(), id),
            (mail_store::SpecialFolder::Archive, "Archived", &parent)
        );
        // 原信归档后，回信草稿仍按原信写入邮箱草稿箱。
        assert!(mb.snapshot().0.iter().any(|m| !m.deleted
            && m.folder == Folder::Drafts
            && m.email.in_reply_to == vec!["Archived@test".to_owned()]));
        assert_eq!(crate::load_mailbox(dir).unwrap().1.len(), 1);
    }

    #[test]
    fn gmail_recovers_an_interrupted_append_without_expunge_of_other_drafts() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let server = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
            google_oauth: false,
            aliases: Vec::new(),
            address: ADDRESS.into(),
            mock: Some(format!("127.0.0.1:{}:1", server.port)),
            days: Some(0),
        };
        let store = MemoryStore::default();
        save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let raw = |id: &str, parent: &str| {
            format!("From: lin@example.com\r\nTo: maya@example.com\r\nSubject: Re: Pilot\r\nIn-Reply-To: <{parent}>\r\nMessage-ID: <{id}>\r\n\r\n{id}").into_bytes()
        };
        let old = mb
            .append(Folder::Drafts, raw("old@test", "p@test"))
            .unwrap();
        let other = mb
            .append(Folder::Drafts, raw("other@test", "other-parent@test"))
            .unwrap();
        mb.flag_deleted(other, true);
        let new = mb
            .append(Folder::Drafts, raw("new@test", "p@test"))
            .unwrap();
        let mut intent = drafts::ImapReplacement {
            folder: "[Gmail]/Drafts".into(),
            validity: 2,
            old_uid: old as u32,
            parent: "p@test".into(),
            message_id: "new@test".into(),
            old_message_id: None,
        };
        drafts::record_replacement(dir.path(), ADDRESS, &intent).unwrap();
        account.sync_for_draft_exchange(&store, dir.path()).unwrap();
        assert!(mb.snapshot().0.iter().all(|m| !m.deleted));
        intent.validity = 1;
        drafts::record_replacement(dir.path(), ADDRESS, &intent).unwrap();
        account.sync_for_draft_exchange(&store, dir.path()).unwrap();
        let live: Vec<_> = mb
            .snapshot()
            .0
            .into_iter()
            .filter(|m| !m.deleted)
            .map(|m| m.n)
            .collect();
        assert_eq!(live, vec![other, new]);
        assert!(
            drafts::pending_replacements(dir.path(), ADDRESS)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn gmail_recovers_an_interrupted_new_draft_replacement() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let server = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
            google_oauth: false,
            aliases: Vec::new(),
            address: ADDRESS.into(),
            mock: Some(format!("127.0.0.1:{}:1", server.port)),
            days: Some(0),
        };
        let store = MemoryStore::default();
        save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let raw = |id: &str| {
            format!("From: lin@example.com\r\nTo: maya@example.com\r\nSubject: Plan\r\nX-Letterdesk-Draft: plan\r\nMessage-ID: <{id}>\r\n\r\n{id}").into_bytes()
        };
        let old = mb.append(Folder::Drafts, raw("v1@test")).unwrap();
        let new = mb.append(Folder::Drafts, raw("v2@test")).unwrap();
        let intent = drafts::ImapReplacement {
            folder: "[Gmail]/Drafts".into(),
            validity: 1,
            old_uid: old as u32,
            parent: String::new(),
            message_id: "v2@test".into(),
            old_message_id: Some("v1@test".into()),
        };
        drafts::record_replacement(dir.path(), ADDRESS, &intent).unwrap();
        account.sync_for_draft_exchange(&store, dir.path()).unwrap();
        let live: Vec<_> = mb
            .snapshot()
            .0
            .into_iter()
            .filter(|m| !m.deleted)
            .map(|m| m.n)
            .collect();
        assert_eq!(live, vec![new]);
        assert!(
            drafts::pending_replacements(dir.path(), ADDRESS)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn outlook_drafts_across_two_mailboxes() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let graph = graph::start(mb.clone(), "127.0.0.1:0").unwrap();
        let base = &graph.base_url;
        let config = OutlookConfig::with_base(base, base, CLIENT_ID);
        let login = begin_login(&config).unwrap();
        let url = login.authorize_url.clone();
        let browser = std::thread::spawn(move || ureq::get(&url).call().unwrap());
        let tokens = login.finish(&config, Duration::from_secs(10)).unwrap();
        browser.join().unwrap();
        let account = AccountConfig::Outlook {
            aliases: vec![ALIAS.into()],
            address: ADDRESS.into(),
            client_id: CLIENT_ID.into(),
            base: Some(base.clone()),
            days: None,
        };
        let store = MemoryStore::default();
        save_outlook_tokens(&store, ADDRESS, &tokens).unwrap();
        exchange(&account, &store, &mb);
        new_exchange(&account, &store, &mb);
    }
}
