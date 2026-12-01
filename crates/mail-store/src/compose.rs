//! 新邮件（不是回复）和转发的本地草稿，以及它们与邮箱草稿箱的对应关系。
//!
//! 与回信草稿分开存放：没有原信可以关联，切换对话或重启后从“写信”入口继续编辑。
//! 同步时以邮箱服务商的版本为准（PLAN 第 1 节“草稿在别处被改”）：
//! `remote_new` 记录每份本地草稿上次与哪封服务端草稿对应及其内容，用于三方比较。
use super::{DraftLocation, Error};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILE: &str = "new-drafts.sqlite3";
const VERSION: i64 = 4;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub html: String,
    /// 转发时为原信在同一邮箱中的标识（不含 `.eml`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<String>,
}

/// 邮箱草稿箱中一封可在 Letterdesk 编辑的新邮件草稿。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteNew {
    pub message_id: Option<String>,
    pub location: DraftLocation,
    /// 在本地邮箱数据库中的键（不含 `.eml`）；Outlook 为 Graph ID。
    pub key: String,
    /// 草稿信头中的 Letterdesk 草稿标识。Gmail 每次修改草稿键都会变，靠它认出同一份草稿。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub content: NewDraft,
}

/// 刚写入邮箱的版本：Outlook 为 ETag，Gmail 为新版本的 Message-ID。
pub struct PublishedNew {
    pub revision: String,
    pub sent_content: NewDraft,
}

fn read_only(dir: &Path) -> Result<Option<(Connection, i64)>, Error> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    match conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
        0 => Ok(None),
        v @ 1..=VERSION => Ok(Some((conn, v))),
        v => Err(Error::Version(v)),
    }
}

fn row_draft(r: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<NewDraft> {
    Ok(NewDraft {
        to: r.get(offset)?,
        cc: r.get(offset + 1)?,
        subject: r.get(offset + 2)?,
        html: r.get(offset + 3)?,
        forward: r.get(offset + 4)?,
        sender: r.get(offset + 5)?,
    })
}

/// 全部未发送的新邮件，最近编辑的在前。
pub fn list(dir: &Path) -> Result<Vec<(String, NewDraft)>, Error> {
    let Some((conn, version)) = read_only(dir)? else {
        return Ok(Vec::new());
    };
    let sender = if version >= 4 { "sender" } else { "NULL" };
    let forward = if version >= 2 { "forward" } else { "NULL" };
    let mut query = conn.prepare(&format!(
        "SELECT id, recipient, cc, subject, html, {forward}, {sender} FROM new_drafts ORDER BY updated DESC"
    ))?;
    Ok(query
        .query_map([], |r| Ok((r.get(0)?, row_draft(r, 1)?)))?
        .collect::<Result<_, _>>()?)
}

fn open(dir: &Path) -> Result<Connection, Error> {
    std::fs::create_dir_all(dir)?;
    Ok(Connection::open(dir.join(FILE))?)
}

fn schema(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 {
        tx.execute_batch(
            "CREATE TABLE new_drafts (id TEXT PRIMARY KEY NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL,
             subject TEXT NOT NULL, html TEXT NOT NULL, updated INTEGER NOT NULL);",
        )?;
        version = 1;
    }
    if version == 1 {
        // 版本 2：记录转发的原信。
        tx.execute_batch("ALTER TABLE new_drafts ADD COLUMN forward TEXT;")?;
        version = 2;
    }
    if version == 2 {
        // 版本 3：与邮箱草稿箱的对应关系。
        tx.execute_batch(
            "CREATE TABLE remote_new (id TEXT PRIMARY KEY NOT NULL, snapshot TEXT NOT NULL);",
        )?;
        version = 3;
    }
    if version == 3 {
        tx.execute_batch("ALTER TABLE new_drafts ADD COLUMN sender TEXT;")?;
        version = 4;
    }
    if version != VERSION {
        return Err(Error::Version(version));
    }
    tx.pragma_update(None, "user_version", VERSION)?;
    Ok(())
}

fn current(tx: &Transaction<'_>, id: &str) -> Result<Option<NewDraft>, Error> {
    Ok(tx
        .query_row(
            "SELECT recipient, cc, subject, html, forward, sender FROM new_drafts WHERE id=?1",
            [id],
            |r| row_draft(r, 0),
        )
        .optional()?)
}

fn replace(
    tx: &Transaction<'_>,
    id: &str,
    previous: Option<&NewDraft>,
    next: Option<&NewDraft>,
) -> Result<(), Error> {
    if let Some(old) = previous
        && tx.execute(
            "DELETE FROM new_drafts WHERE id=?1 AND recipient=?2 AND cc=?3 AND subject=?4 AND html=?5 AND forward IS ?6 AND sender IS ?7",
            params![id, old.to, old.cc, old.subject, old.html, old.forward, old.sender],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    if let Some(new) = next
        && tx.execute(
            "INSERT INTO new_drafts (id, recipient, cc, subject, html, updated, forward, sender)
             SELECT ?1, ?2, ?3, ?4, ?5, coalesce(max(updated), 0) + 1, ?6, ?7 FROM new_drafts WHERE true
             ON CONFLICT(id) DO NOTHING",
            params![id, new.to, new.cc, new.subject, new.html, new.forward, new.sender],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    Ok(())
}

/// 保存前核对上次读到的版本，避免覆盖另一个窗口的修改。`next` 为空时删除（发出或放弃）。
/// 已同步到邮箱的草稿被删除后，下次同步会清理邮箱中的对应草稿。
pub fn save(
    dir: &Path,
    id: &str,
    previous: Option<&NewDraft>,
    next: Option<&NewDraft>,
) -> Result<(), Error> {
    if previous.is_none() && next.is_none() {
        return Ok(());
    }
    let mut conn = open(dir)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    replace(&tx, id, previous, next)?;
    tx.commit()?;
    Ok(())
}

fn mappings(tx: &Transaction<'_>) -> Result<BTreeMap<String, RemoteNew>, Error> {
    let mut query = tx.prepare("SELECT id, snapshot FROM remote_new")?;
    let mut rows = query.query([])?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next()? {
        result.insert(
            row.get::<_, String>(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        );
    }
    Ok(result)
}

fn map(tx: &Transaction<'_>, id: &str, remote: Option<&RemoteNew>) -> Result<(), Error> {
    match remote {
        Some(remote) => tx.execute(
            "INSERT OR REPLACE INTO remote_new VALUES (?1, ?2)",
            params![id, serde_json::to_string(remote)?],
        )?,
        None => tx.execute("DELETE FROM remote_new WHERE id=?1", [id])?,
    };
    Ok(())
}

fn acknowledges(remote: &RemoteNew, revision: &str) -> bool {
    match &remote.location {
        DraftLocation::Outlook { etag } => etag.as_deref() == Some(revision),
        DraftLocation::Gmail { .. } => remote.message_id.as_deref() == Some(revision),
    }
}

/// 用一次完整的草稿箱快照更新本地新邮件草稿，返回因两边都改过而另存的本地副本数。
///
/// - 刚写入（`published`）的草稿按版本找到服务端对应项；本地未再修改时采用服务端规范化后的内容。
/// - 服务端改过、本地没改（或本地已删除）：采用服务端版本。两边都改过：采用服务端版本，
///   本地内容另存为一份新的本地草稿。
/// - 服务端已没有（在别处发出或删除）：本地没改则一起删除；本地改过则保留，下次重新写入。
/// - 没有对应本地草稿的服务端草稿（来自其他设备或客户端）导入为新的本地草稿。
pub fn reconcile(
    dir: &Path,
    remote: &BTreeMap<String, RemoteNew>,
    published: &BTreeMap<String, PublishedNew>,
) -> Result<usize, Error> {
    if remote.is_empty() && !dir.join(FILE).try_exists()? {
        return Ok(0);
    }
    let mut conn = open(dir)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    let before = mappings(&tx)?;
    let mut claimed = BTreeSet::new();
    let mut copies = 0;
    for (id, base) in &before {
        let local = current(&tx, id)?;
        if let Some(p) = published.get(id)
            && let Some(found) = remote.values().find(|r| acknowledges(r, &p.revision))
        {
            claimed.insert(found.key.clone());
            if local.as_ref() == Some(&p.sent_content) {
                replace(&tx, id, local.as_ref(), Some(&found.content))?;
            }
            map(&tx, id, Some(found))?;
            continue;
        }
        let now = remote.get(&base.key).or_else(|| {
            base.anchor.as_ref().and_then(|anchor| {
                remote
                    .values()
                    .find(|r| r.anchor.as_ref() == Some(anchor) && !claimed.contains(&r.key))
            })
        });
        match now {
            Some(now) if now.content == base.content => {
                claimed.insert(now.key.clone());
                map(&tx, id, Some(now))?;
            }
            Some(now) => {
                claimed.insert(now.key.clone());
                if let Some(mine) = local.as_ref().filter(|l| **l != base.content) {
                    tx.execute(
                        "INSERT INTO new_drafts (id, recipient, cc, subject, html, updated, forward, sender)
                         SELECT ?1, ?2, ?3, ?4, ?5, coalesce(max(updated), 0) + 1, ?6, ?7 FROM new_drafts",
                        params![format!("{id}-copy-{}", now.key), mine.to, mine.cc, mine.subject, mine.html, mine.forward, mine.sender],
                    )?;
                    copies += 1;
                }
                replace(&tx, id, local.as_ref(), Some(&now.content))?;
                map(&tx, id, Some(now))?;
            }
            None => {
                if local.is_none() || local.as_ref() == Some(&base.content) {
                    replace(&tx, id, local.as_ref(), None)?;
                }
                map(&tx, id, None)?;
            }
        }
    }
    // 写入后才建立对应关系的新草稿（此前没有 remote_new 记录）。
    for (id, p) in published.iter().filter(|(id, _)| !before.contains_key(*id)) {
        if let Some(found) = remote
            .values()
            .find(|r| !claimed.contains(&r.key) && acknowledges(r, &p.revision))
        {
            claimed.insert(found.key.clone());
            let local = current(&tx, id)?;
            if local.as_ref() == Some(&p.sent_content) {
                replace(&tx, id, local.as_ref(), Some(&found.content))?;
            }
            map(&tx, id, Some(found))?;
        }
    }
    for (key, found) in remote.iter().filter(|(key, _)| !claimed.contains(*key)) {
        let id = found
            .anchor
            .clone()
            .unwrap_or_else(|| format!("remote-{key}"));
        if current(&tx, &id)?.is_none() {
            replace(&tx, &id, None, Some(&found.content))?;
        }
        map(&tx, &id, Some(found))?;
    }
    tx.commit()?;
    Ok(copies)
}

/// 需要写入邮箱的草稿：(标识, 上次同步的服务端版本, 当前本地内容)。
/// 本地为空表示已发出或放弃，需要清理邮箱中的草稿。
pub type Pending = (String, Option<RemoteNew>, Option<NewDraft>);

pub fn pending(dir: &Path) -> Result<Vec<Pending>, Error> {
    if !dir.join(FILE).try_exists()? {
        return Ok(Vec::new());
    }
    let mut conn = open(dir)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
    schema(&tx)?;
    let before = mappings(&tx)?;
    let mut result = Vec::new();
    let ids: BTreeSet<String> = before
        .keys()
        .cloned()
        .chain(list_tx(&tx)?.into_iter().map(|(id, _)| id))
        .collect();
    for id in ids {
        let base = before.get(&id).cloned();
        let local = current(&tx, &id)?;
        if base.as_ref().map(|b| &b.content) != local.as_ref() {
            result.push((id, base, local));
        }
    }
    tx.commit()?;
    Ok(result)
}

fn list_tx(tx: &Transaction<'_>) -> Result<Vec<(String, NewDraft)>, Error> {
    let mut query =
        tx.prepare("SELECT id, recipient, cc, subject, html, forward, sender FROM new_drafts")?;
    Ok(query
        .query_map([], |r| Ok((r.get(0)?, row_draft(r, 1)?)))?
        .collect::<Result<_, _>>()?)
}

/// 上次同步时这份草稿对应的服务端版本。
pub fn baseline(dir: &Path, id: &str) -> Result<Option<RemoteNew>, Error> {
    let Some((conn, version)) = read_only(dir)? else {
        return Ok(None);
    };
    if version < 3 {
        return Ok(None);
    }
    let json: Option<String> = conn
        .query_row("SELECT snapshot FROM remote_new WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(json.map(|v| serde_json::from_str(&v)).transpose()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_new_drafts_apart_and_refuses_stale_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(list(dir).unwrap().is_empty());
        let first = NewDraft {
            to: "maya@example.com".into(),
            subject: "Plan".into(),
            ..Default::default()
        };
        let second = NewDraft {
            subject: "Fwd: 无收件人".into(),
            html: "<p>稍后再写</p>".into(),
            forward: Some("gm-7".into()),
            ..Default::default()
        };
        save(dir, "a", None, Some(&first)).unwrap();
        save(dir, "b", None, Some(&second)).unwrap();
        assert!(matches!(
            save(dir, "a", None, Some(&second)),
            Err(Error::DraftConflict)
        ));
        let edited = NewDraft {
            html: "<p>Draft</p>".into(),
            ..first.clone()
        };
        save(dir, "a", Some(&first), Some(&edited)).unwrap();
        assert_eq!(
            list(dir).unwrap(),
            vec![("a".into(), edited.clone()), ("b".into(), second.clone())]
        );
        assert!(matches!(
            save(dir, "a", Some(&first), None),
            Err(Error::DraftConflict)
        ));
        save(dir, "a", Some(&edited), None).unwrap();
        assert_eq!(list(dir).unwrap(), vec![("b".into(), second)]);
    }

    #[test]
    fn upgrades_version_one_drafts() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        {
            let conn = Connection::open(dir.join(FILE)).unwrap();
            conn.execute_batch(
                "CREATE TABLE new_drafts (id TEXT PRIMARY KEY NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL,
                 subject TEXT NOT NULL, html TEXT NOT NULL, updated INTEGER NOT NULL);
                 INSERT INTO new_drafts VALUES ('old', 'a@b.co', '', 'Old', '', 1);
                 PRAGMA user_version=1;",
            )
            .unwrap();
        }
        let old = NewDraft {
            to: "a@b.co".into(),
            subject: "Old".into(),
            ..Default::default()
        };
        assert_eq!(list(dir).unwrap(), vec![("old".into(), old.clone())]);
        assert_eq!(baseline(dir, "old").unwrap(), None);
        let forward = NewDraft {
            forward: Some("gm-1".into()),
            ..old.clone()
        };
        save(dir, "old", Some(&old), Some(&forward)).unwrap();
        assert_eq!(list(dir).unwrap(), vec![("old".into(), forward)]);
    }

    fn remote(key: &str, etag: &str, subject: &str) -> RemoteNew {
        RemoteNew {
            message_id: Some(format!("{key}@x")),
            location: DraftLocation::Outlook {
                etag: Some(etag.into()),
            },
            key: key.into(),
            anchor: None,
            content: NewDraft {
                to: "a@b.co".into(),
                subject: subject.into(),
                ..Default::default()
            },
        }
    }

    fn one(r: RemoteNew) -> BTreeMap<String, RemoteNew> {
        BTreeMap::from([(r.key.clone(), r)])
    }

    #[test]
    fn three_way_merge_with_the_drafts_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let typed = NewDraft {
            to: "a@b.co".into(),
            subject: "Plan".into(),
            html: "<p>typed</p>".into(),
            ..Default::default()
        };
        save(dir, "mine", None, Some(&typed)).unwrap();
        assert_eq!(
            pending(dir).unwrap(),
            vec![("mine".into(), None, Some(typed.clone()))]
        );

        // 写入后按 ETag 认领服务端版本，并采用服务端规范化后的内容。
        let written = remote("K1", "e1", "Plan");
        let published = BTreeMap::from([(
            "mine".to_owned(),
            PublishedNew {
                revision: "e1".into(),
                sent_content: typed.clone(),
            },
        )]);
        assert_eq!(
            reconcile(dir, &one(written.clone()), &published).unwrap(),
            0
        );
        assert_eq!(
            list(dir).unwrap(),
            vec![("mine".into(), written.content.clone())]
        );
        assert!(pending(dir).unwrap().is_empty());

        // 另一设备改了主题：本地没改，直接采用。
        let phone = remote("K1", "e2", "Plan v2");
        reconcile(dir, &one(phone.clone()), &BTreeMap::new()).unwrap();
        assert_eq!(list(dir).unwrap()[0].1.subject, "Plan v2");

        // 两边都改：采用服务端版本，本地内容另存一份。
        let local = NewDraft {
            subject: "Plan local".into(),
            ..phone.content.clone()
        };
        save(dir, "mine", Some(&phone.content), Some(&local)).unwrap();
        let web = remote("K1", "e3", "Plan web");
        assert_eq!(
            reconcile(dir, &one(web.clone()), &BTreeMap::new()).unwrap(),
            1
        );
        let drafts = list(dir).unwrap();
        assert_eq!(drafts.len(), 2);
        assert!(drafts.contains(&("mine".into(), web.content.clone())));
        assert!(drafts.iter().any(|(id, d)| id != "mine" && d == &local));
        let copy = drafts
            .iter()
            .find(|(id, _)| id != "mine")
            .unwrap()
            .0
            .clone();
        assert_eq!(
            pending(dir).unwrap(),
            vec![(copy.clone(), None, Some(local.clone()))]
        );
        save(dir, &copy, Some(&local), None).unwrap();

        // 其他客户端新建的草稿导入为本地草稿；本地放弃后等待清理服务端。
        let other = remote("K9", "e1", "From web");
        let both = BTreeMap::from([
            (web.key.clone(), web.clone()),
            (other.key.clone(), other.clone()),
        ]);
        reconcile(dir, &both, &BTreeMap::new()).unwrap();
        assert!(
            list(dir)
                .unwrap()
                .contains(&("remote-K9".into(), other.content.clone()))
        );
        save(dir, "remote-K9", Some(&other.content), None).unwrap();
        assert_eq!(
            pending(dir).unwrap(),
            vec![("remote-K9".into(), Some(other.clone()), None)]
        );

        // 服务端草稿已删除（清理完成，或在别处发出）：本地没改则一起删除。
        reconcile(dir, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        assert!(list(dir).unwrap().is_empty());
        assert!(pending(dir).unwrap().is_empty());
    }

    #[test]
    fn follows_a_gmail_draft_across_rewrites_by_its_anchor() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let anchored = |key: &str, subject: &str| RemoteNew {
            message_id: Some(format!("{key}@x")),
            location: DraftLocation::Gmail {
                folder: "Drafts".into(),
                validity: 1,
                uid: 1,
            },
            key: key.into(),
            anchor: Some("plan".into()),
            content: NewDraft {
                to: "a@b.co".into(),
                subject: subject.into(),
                ..Default::default()
            },
        };
        // 另一设备写入的草稿按标识导入，本机沿用同一个标识。
        let first = anchored("gm-1", "Plan");
        reconcile(dir, &one(first.clone()), &BTreeMap::new()).unwrap();
        assert_eq!(
            list(dir).unwrap(),
            vec![("plan".into(), first.content.clone())]
        );
        // 另一设备修改后键变了，仍认作同一份。
        let second = anchored("gm-2", "Plan v2");
        reconcile(dir, &one(second.clone()), &BTreeMap::new()).unwrap();
        assert_eq!(
            list(dir).unwrap(),
            vec![("plan".into(), second.content.clone())]
        );
        assert!(pending(dir).unwrap().is_empty());
    }

    #[test]
    fn keeps_local_edits_when_the_server_copy_disappears() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let base = remote("K1", "e1", "Plan");
        reconcile(dir, &one(base.clone()), &BTreeMap::new()).unwrap();
        let edited = NewDraft {
            subject: "Plan edited".into(),
            ..base.content.clone()
        };
        save(dir, "remote-K1", Some(&base.content), Some(&edited)).unwrap();
        reconcile(dir, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        assert_eq!(
            list(dir).unwrap(),
            vec![("remote-K1".into(), edited.clone())]
        );
        assert_eq!(
            pending(dir).unwrap(),
            vec![("remote-K1".into(), None, Some(edited))]
        );
    }
}
