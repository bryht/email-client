//! 将邮箱草稿与原信关联，在用户同步邮箱时交换本地和远端版本。
use crate::{html, reply};
use mail_core::Email;
use mail_store::drafts::{self, LocalDraft, Published, RemoteDraft};
use mail_sync::account::{AccountConfig, LoginMode};
use mail_sync::compose::{ReplyDraft, reply_subject};
use mail_sync::credentials::SecretStore;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default)]
struct Snapshot {
    messages: Vec<(Email, String)>,
    remote: BTreeMap<String, RemoteDraft>,
    blocked: BTreeSet<String>,
    skipped: BTreeSet<String>,
}

impl Snapshot {
    fn read(dir: &Path, account: &AccountConfig) -> Result<Self, String> {
        let mut snapshot = Self::default();
        let mut candidates = Vec::new();
        mail_store::visit_mailbox(dir, |key, raw, location| {
            let id = key.strip_suffix(".eml").unwrap_or(&key).to_owned();
            match location {
                None => {
                    if let Ok(email) = Email::parse(&raw) {
                        snapshot.messages.push((email, id));
                    }
                }
                Some(location) => candidates.push((id, raw, location.clone())),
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
            if !email.from.address.eq_ignore_ascii_case(account.address())
                || mime.bcc().is_some()
                || mime.attachment_count() > 0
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
                    message_id: email.message_id,
                    content: LocalDraft {
                        to: reply::format_list(&email.to),
                        cc: reply::format_list(&email.cc),
                        html: html::clean_composer_html(email.html.trim_end_matches(['\r', '\n'])),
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

pub struct SyncResult {
    pub messages: Vec<(Email, String)>,
    pub status: String,
}

fn outgoing(value: &LocalDraft) -> Result<ReplyDraft, String> {
    let html = html::clean_composer_html(&value.html);
    let to = reply::parse_list(&value.to)?;
    let cc = reply::parse_list(&value.cc)?;
    if to.is_empty() && cc.is_empty() {
        return Err("草稿尚未填写收件人".into());
    }
    Ok(ReplyDraft {
        to,
        cc,
        text: html::html_to_text(&html),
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
        return Err("邮箱草稿已改变，请先点击“同步”并核对要发送的版本".into());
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
        .map_err(|e| format!("无法开始草稿同步：{e}"))?;
    let mut connection = account
        .connection(store, login)
        .map_err(|e| e.to_string())?;
    let stats = connection.sync(dir, true).map_err(|e| e.to_string())?;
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
    if writes > 0 {
        connection
            .sync(dir, false)
            .map_err(|e| format!("已写入 {writes} 份邮箱草稿，等待下次同步核对：{e}"))?;
        snapshot = Snapshot::read(dir, account)?;
        copies += snapshot.reconcile(dir, &published)?;
    }
    let mut status = format!(
        "同步完成：新增 {}，删除 {}，写入或清理草稿 {writes}",
        stats.downloaded, stats.removed
    );
    if copies > 0 {
        status.push_str(&format!("；已保留 {copies} 份本地副本"));
    }
    if !snapshot.skipped.is_empty() || !snapshot.blocked.is_empty() {
        status.push_str("；部分草稿需在邮箱中编辑");
    }
    if let Some(error) = errors.first() {
        status.push_str(&format!("；{} 份草稿未同步：{error}", errors.len()));
    }
    Ok(SyncResult {
        messages: snapshot.messages,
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

    fn synced(account: &AccountConfig, store: &MemoryStore, dir: &Path) -> SyncResult {
        let result = sync(account, store, dir, LoginMode::SavedOnly).unwrap();
        assert!(!result.status.contains("未同步"), "{}", result.status);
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
            to: "maya@example.com".into(),
            cc: "copy@example.com".into(),
            html: format!("<p>{body}</p>"),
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
        assert!(result.status.contains("1 份本地副本"), "{}", result.status);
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
        synced(account, store, phone.path());
        assert!(drafts::load(phone.path()).unwrap().is_empty());
    }

    #[test]
    fn gmail_drafts_across_two_mailboxes() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let imap = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let smtp = smtp::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
            address: ADDRESS.into(),
            mock: Some(format!("127.0.0.1:{}:{}", imap.port, smtp.port)),
            days: Some(0),
        };
        let store = MemoryStore::default();
        save_gmail_password(&store, ADDRESS, APP_PASSWORD).unwrap();
        exchange(&account, &store, &mb);
    }

    #[test]
    fn gmail_recovers_an_interrupted_append_without_expunge_of_other_drafts() {
        let mb = Mailbox::new(ADDRESS, "Lin");
        let server = imap::start(mb.clone(), "127.0.0.1:0").unwrap();
        let account = AccountConfig::Gmail {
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
            address: ADDRESS.into(),
            client_id: CLIENT_ID.into(),
            base: Some(base.clone()),
        };
        let store = MemoryStore::default();
        save_outlook_tokens(&store, ADDRESS, &tokens).unwrap();
        exchange(&account, &store, &mb);
    }
}
