//! 本地回信草稿独立于收信事务，慢速网络同步期间仍可保存输入。
use super::Error;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILE: &str = "reply-drafts.sqlite3";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    pub to: String,
    pub cc: String,
    pub html: String,
}

pub fn load(dir: &Path) -> Result<BTreeMap<String, LocalDraft>, Error> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let schema: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match schema {
        0 => return Ok(BTreeMap::new()),
        1..=3 => (),
        v => return Err(Error::Version(v)),
    }
    let sender = if schema >= 3 { "sender" } else { "NULL" };
    let mut query = conn.prepare(&format!(
        "SELECT parent, recipient, cc, html, {sender} FROM drafts"
    ))?;
    Ok(query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                LocalDraft {
                    sender: r.get(4)?,
                    to: r.get(1)?,
                    cc: r.get(2)?,
                    html: r.get(3)?,
                },
            ))
        })?
        .collect::<Result<_, _>>()?)
}

/// 成功保存前比较上次读到的版本，避免另一窗口的新草稿被覆盖或被迟到的发送确认删除。
pub fn save(
    dir: &Path,
    parent: &str,
    previous: Option<&LocalDraft>,
    next: Option<&LocalDraft>,
) -> Result<(), Error> {
    std::fs::create_dir_all(dir)?;
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    replace(&tx, parent, previous, next)?;
    tx.commit()?;
    Ok(())
}

fn schema(tx: &Transaction<'_>) -> Result<(), Error> {
    match tx.pragma_query_value(None, "user_version", |row| row.get(0))? {
        0 => {
            tx.execute_batch("CREATE TABLE drafts (parent TEXT PRIMARY KEY NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL, html TEXT NOT NULL)")?;
        }
        1..=3 => (),
        v => return Err(Error::Version(v)),
    }
    if tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? < 2 {
        tx.execute_batch("CREATE TABLE remote_drafts (parent TEXT PRIMARY KEY, snapshot TEXT NOT NULL);
                          CREATE TABLE imap_replacements (message_id TEXT PRIMARY KEY, account TEXT NOT NULL, intent TEXT NOT NULL);
                          CREATE TABLE sent_drafts (parent TEXT PRIMARY KEY, snapshot TEXT NOT NULL);
                          CREATE TABLE draft_copies (id INTEGER PRIMARY KEY, parent TEXT NOT NULL, content TEXT NOT NULL, UNIQUE(parent, content))")?;
        tx.pragma_update(None, "user_version", 2)?;
    }
    if tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? < 3 {
        tx.execute_batch("ALTER TABLE drafts ADD COLUMN sender TEXT; PRAGMA user_version=3;")?;
    }
    Ok(())
}

fn replace(
    tx: &Transaction<'_>,
    parent: &str,
    previous: Option<&LocalDraft>,
    next: Option<&LocalDraft>,
) -> Result<(), Error> {
    if let Some(old) = previous
        && tx.execute(
            "DELETE FROM drafts WHERE parent=?1 AND recipient=?2 AND cc=?3 AND html=?4 AND sender IS ?5",
            params![parent, old.to, old.cc, old.html, old.sender],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    if let Some(new) = next
        && tx.execute(
            "INSERT INTO drafts VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(parent) DO NOTHING",
            params![parent, new.to, new.cc, new.html, new.sender],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    Ok(())
}

/// 上次从草稿箱取回的可编辑版本。不同服务端邮件即使正文相同也分开记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDraft {
    pub message_id: Option<String>,
    pub location: super::DraftLocation,
    pub key: String,
    pub content: LocalDraft,
}

fn current(tx: &Transaction<'_>, parent: &str) -> Result<Option<LocalDraft>, Error> {
    Ok(tx
        .query_row(
            "SELECT recipient, cc, html, sender FROM drafts WHERE parent=?1",
            [parent],
            |r| {
                Ok(LocalDraft {
                    sender: r.get(3)?,
                    to: r.get(0)?,
                    cc: r.get(1)?,
                    html: r.get(2)?,
                })
            },
        )
        .optional()?)
}

/// 服务商确认写入的版本和提交时的本地内容。
pub struct Published {
    pub revision: String,
    pub sent_content: LocalDraft,
}

/// 用一次完整的草稿箱快照做三方比较。无法唯一匹配或无法完整编辑的草稿保持原状。
pub fn reconcile(
    dir: &Path,
    remote: &BTreeMap<String, RemoteDraft>,
    blocked: &BTreeSet<String>,
    skipped: &BTreeSet<String>,
    published: &BTreeMap<String, Published>,
) -> Result<usize, Error> {
    if remote.is_empty() && !dir.join(FILE).try_exists()? {
        return Ok(0);
    }
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    let mut before = BTreeMap::new();
    {
        let mut query = tx.prepare("SELECT parent, snapshot FROM remote_drafts")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            before.insert(
                row.get::<_, String>(0)?,
                serde_json::from_str::<RemoteDraft>(&row.get::<_, String>(1)?)?,
            );
        }
    }
    let mut copies = 0;
    for parent in before.keys().chain(remote.keys()).collect::<BTreeSet<_>>() {
        let old = before.get(parent);
        let next = remote.get(parent);
        if blocked.contains(parent) || old.is_some_and(|r| skipped.contains(&r.key)) || old == next
        {
            continue;
        }
        let local = current(&tx, parent)?;
        let content = next.map(|r| &r.content);
        let acknowledged = published.get(parent).filter(|p| {
            next.is_some_and(|remote| match &remote.location {
                super::DraftLocation::Outlook { etag } => etag.as_ref() == Some(&p.revision),
                super::DraftLocation::Gmail { .. } => {
                    remote.message_id.as_ref() == Some(&p.revision)
                }
            })
        });
        let body_changed =
            old.map(|r| &r.content) != content || (local.is_none() && next.is_some());
        if body_changed
            && acknowledged.is_none()
            && let Some(local) = &local
            && Some(local) != old.map(|r| &r.content)
            && Some(local) != content
        {
            copies += tx.execute(
                "INSERT OR IGNORE INTO draft_copies(parent, content) VALUES (?1, ?2)",
                params![parent, serde_json::to_string(local)?],
            )?;
        }
        if body_changed && acknowledged.is_none_or(|p| Some(&p.sent_content) == local.as_ref()) {
            replace(&tx, parent, local.as_ref(), content)?;
        }
        tx.execute("DELETE FROM sent_drafts WHERE parent=?1", [parent])?;
        match next {
            Some(next) => {
                tx.execute(
                    "INSERT OR REPLACE INTO remote_drafts VALUES (?1, ?2)",
                    params![parent, serde_json::to_string(next)?],
                )?;
            }
            None => {
                tx.execute("DELETE FROM remote_drafts WHERE parent=?1", [parent])?;
            }
        }
    }
    tx.commit()?;
    Ok(copies)
}

/// 确认发送后，将待清理的远端版本与本地删除一起提交。
pub fn sent(
    dir: &Path,
    parent: &str,
    previous: Option<&LocalDraft>,
    sent_version: Option<&RemoteDraft>,
) -> Result<(), Error> {
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    if current(&tx, parent)?.as_ref() != previous {
        return Err(Error::DraftConflict);
    }
    let base: Option<String> = tx
        .query_row(
            "SELECT snapshot FROM remote_drafts WHERE parent=?1",
            [parent],
            |r| r.get(0),
        )
        .optional()?;
    let expected = sent_version.map(serde_json::to_string).transpose()?;
    if base != expected {
        return Err(Error::DraftConflict);
    }
    replace(&tx, parent, previous, None)?;
    if let Some(version) = expected {
        tx.execute(
            "INSERT OR REPLACE INTO sent_drafts VALUES (?1,?2)",
            params![parent, version],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn baseline(dir: &Path, parent: &str) -> Result<Option<RemoteDraft>, Error> {
    let Some(conn) = open_index(dir)? else {
        return Ok(None);
    };
    let json: Option<String> = conn
        .query_row(
            "SELECT snapshot FROM remote_drafts WHERE parent=?1",
            [parent],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json.map(|v| serde_json::from_str(&v)).transpose()?)
}

/// APPEND 与删除旧 UID 之间可能断线，记录这次替换专用的 Message-ID。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImapReplacement {
    pub folder: String,
    pub validity: u32,
    pub old_uid: u32,
    pub parent: String,
    pub message_id: String,
    /// 新邮件草稿没有原信，按旧版本的 Message-ID 核对；回信草稿为空，按 `parent` 核对。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_message_id: Option<String>,
}

pub fn record_replacement(
    dir: &Path,
    account: &str,
    intent: &ImapReplacement,
) -> Result<(), Error> {
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    tx.execute(
        "INSERT INTO imap_replacements VALUES (?1, ?2, ?3)",
        params![intent.message_id, account, serde_json::to_string(intent)?],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn pending_replacements(dir: &Path, account: &str) -> Result<Vec<ImapReplacement>, Error> {
    let Some(conn) = open_index(dir)? else {
        return Ok(vec![]);
    };
    let mut stmt = conn.prepare("SELECT intent FROM imap_replacements WHERE account=?1")?;
    let mut rows = stmt.query([account])?;
    let mut intents = vec![];
    while let Some(r) = rows.next()? {
        intents.push(serde_json::from_str(&r.get::<_, String>(0)?)?)
    }
    Ok(intents)
}

pub fn finish_replacement(dir: &Path, message_id: &str) -> Result<(), Error> {
    let conn = Connection::open(dir.join(FILE))?;
    conn.execute(
        "DELETE FROM imap_replacements WHERE message_id=?1",
        [message_id],
    )?;
    Ok(())
}

fn open_index(dir: &Path) -> Result<Option<Connection>, Error> {
    if !dir.join(FILE).try_exists()? {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(dir.join(FILE), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    match conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? {
        0 | 1 => Ok(None),
        2 | 3 => Ok(Some(conn)),
        version => Err(Error::Version(version)),
    }
}

pub fn sent_versions(dir: &Path) -> Result<BTreeMap<String, RemoteDraft>, Error> {
    let Some(conn) = open_index(dir)? else {
        return Ok(BTreeMap::new());
    };
    let mut stmt = conn.prepare("SELECT parent,snapshot FROM sent_drafts")?;
    let mut rows = stmt.query([])?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next()? {
        result.insert(
            row.get(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        );
    }
    Ok(result)
}

/// 用户选回副本时，也保留此刻写信框中的内容。
pub fn restore_copy(
    dir: &Path,
    parent: &str,
    id: i64,
    expected: Option<&LocalDraft>,
) -> Result<LocalDraft, Error> {
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema(&tx)?;
    let value: String = tx.query_row(
        "SELECT content FROM draft_copies WHERE parent=?1 AND id=?2",
        params![parent, id],
        |r| r.get(0),
    )?;
    let chosen = serde_json::from_str(&value)?;
    replace(&tx, parent, expected, Some(&chosen))?;
    tx.execute(
        "DELETE FROM draft_copies WHERE parent=?1 AND id=?2",
        params![parent, id],
    )?;
    if let Some(old) = expected
        && old != &chosen
    {
        tx.execute(
            "INSERT OR IGNORE INTO draft_copies(parent,content) VALUES (?1,?2)",
            params![parent, serde_json::to_string(old)?],
        )?;
    }
    tx.commit()?;
    Ok(chosen)
}

pub fn copy_parents(dir: &Path) -> Result<BTreeSet<String>, Error> {
    let Some(conn) = open_index(dir)? else {
        return Ok(BTreeSet::new());
    };
    let mut query = conn.prepare("SELECT DISTINCT parent FROM draft_copies")?;
    Ok(query
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

pub fn copies(dir: &Path, parent: &str) -> Result<Vec<(i64, LocalDraft)>, Error> {
    let Some(conn) = open_index(dir)? else {
        return Ok(vec![]);
    };
    let mut query =
        conn.prepare("SELECT id, content FROM draft_copies WHERE parent=?1 ORDER BY id DESC")?;
    let mut rows = query.query([parent])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        result.push((
            row.get(0)?,
            serde_json::from_str(&row.get::<_, String>(1)?)?,
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_a_copy_before_the_first_sync_after_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join(FILE)).unwrap();
        db.execute_batch(r#"
            CREATE TABLE drafts (parent TEXT PRIMARY KEY, recipient TEXT NOT NULL, cc TEXT NOT NULL, html TEXT NOT NULL);
            CREATE TABLE draft_copies (id INTEGER PRIMARY KEY, parent TEXT NOT NULL, content TEXT NOT NULL, UNIQUE(parent, content));
            INSERT INTO drafts VALUES ('first', 'a@example.com', '', '当前版本');
            INSERT INTO draft_copies VALUES (1, 'first', '{"to":"a@example.com","cc":"","html":"旧副本"}');
            PRAGMA user_version=2;"#).unwrap();
        drop(db);
        let old = load(dir.path()).unwrap().remove("first").unwrap();
        let restored = restore_copy(dir.path(), "first", 1, Some(&old)).unwrap();
        assert_eq!(restored.html, "旧副本");
        assert_eq!(restored.sender, None);
        assert_eq!(load(dir.path()).unwrap()["first"], restored);
    }

    #[test]
    fn restores_recipients_and_body_and_only_clears_the_sent_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(load(path).unwrap().is_empty());
        assert!(!path.join(FILE).exists());
        let old = LocalDraft {
            sender: None,
            to: "梅 <m@test.org>".into(),
            cc: "".into(),
            html: "<b>初稿</b>".into(),
        };
        let new = LocalDraft {
            html: "修改".into(),
            ..old.clone()
        };
        save(path, "first", None, Some(&old)).unwrap();
        save(path, "second", None, Some(&new)).unwrap();
        assert_eq!(load(path).unwrap()["first"], old);
        save(path, "first", Some(&old), Some(&new)).unwrap();
        assert!(matches!(
            save(path, "first", Some(&old), None),
            Err(Error::DraftConflict)
        ));
        assert_eq!(load(path).unwrap()["first"], new);
        save(path, "first", Some(&new), None).unwrap();
        assert_eq!(
            load(path).unwrap(),
            BTreeMap::from([("second".into(), new)])
        );
    }
}
