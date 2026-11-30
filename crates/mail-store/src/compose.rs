//! 新邮件（不是回复）的本地草稿。与回信草稿分开存放：没有原信可以关联，
//! 切换对话或重启后从“写信”入口继续编辑。
use super::Error;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "new-drafts.sqlite3";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDraft {
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub html: String,
}

/// 全部未发送的新邮件，最近编辑的在前。
pub fn list(dir: &Path) -> Result<Vec<(String, NewDraft)>, Error> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    match conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
        0 => return Ok(Vec::new()),
        1 => (),
        v => return Err(Error::Version(v)),
    }
    let mut query = conn
        .prepare("SELECT id, recipient, cc, subject, html FROM new_drafts ORDER BY updated DESC")?;
    Ok(query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                NewDraft {
                    to: r.get(1)?,
                    cc: r.get(2)?,
                    subject: r.get(3)?,
                    html: r.get(4)?,
                },
            ))
        })?
        .collect::<Result<_, _>>()?)
}

/// 保存前核对上次读到的版本，避免覆盖另一个窗口的修改。`next` 为空时删除（发出或放弃）。
pub fn save(
    dir: &Path,
    id: &str,
    previous: Option<&NewDraft>,
    next: Option<&NewDraft>,
) -> Result<(), Error> {
    if previous.is_none() && next.is_none() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let mut conn = Connection::open(dir.join(FILE))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
        0 => {
            tx.execute_batch(
                "CREATE TABLE new_drafts (id TEXT PRIMARY KEY NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL,
                 subject TEXT NOT NULL, html TEXT NOT NULL, updated INTEGER NOT NULL);
                 PRAGMA user_version=1;",
            )?;
        }
        1 => (),
        v => return Err(Error::Version(v)),
    }
    if let Some(old) = previous
        && tx.execute(
            "DELETE FROM new_drafts WHERE id=?1 AND recipient=?2 AND cc=?3 AND subject=?4 AND html=?5",
            params![id, old.to, old.cc, old.subject, old.html],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    if let Some(new) = next
        && tx.execute(
            "INSERT INTO new_drafts SELECT ?1, ?2, ?3, ?4, ?5, coalesce(max(updated), 0) + 1 FROM new_drafts WHERE true
             ON CONFLICT(id) DO NOTHING",
            params![id, new.to, new.cc, new.subject, new.html],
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
            subject: "无收件人".into(),
            html: "<p>稍后再写</p>".into(),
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
}
