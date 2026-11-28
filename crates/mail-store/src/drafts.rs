//! 本地回信草稿独立于收信事务，慢速网络同步期间仍可保存输入。
use super::Error;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::collections::BTreeMap;
use std::path::Path;

const FILE: &str = "reply-drafts.sqlite3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDraft {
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
        1 => (),
        v => return Err(Error::Version(v)),
    }
    let mut query = conn.prepare("SELECT parent, recipient, cc, html FROM drafts")?;
    Ok(query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                LocalDraft {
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
    match tx.pragma_query_value(None, "user_version", |row| row.get(0))? {
        0 => {
            tx.execute_batch("CREATE TABLE drafts (parent TEXT PRIMARY KEY NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL, html TEXT NOT NULL)")?;
            tx.pragma_update(None, "user_version", 1)?;
        }
        1 => (),
        v => return Err(Error::Version(v)),
    }
    if let Some(old) = previous
        && tx.execute(
            "DELETE FROM drafts WHERE parent=?1 AND recipient=?2 AND cc=?3 AND html=?4",
            params![parent, old.to, old.cc, old.html],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    if let Some(new) = next
        && tx.execute(
            "INSERT INTO drafts VALUES (?1, ?2, ?3, ?4) ON CONFLICT(parent) DO NOTHING",
            params![parent, new.to, new.cc, new.html],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_recipients_and_body_and_only_clears_the_sent_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        assert!(load(path).unwrap().is_empty());
        assert!(!path.join(FILE).exists());
        let old = LocalDraft {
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
