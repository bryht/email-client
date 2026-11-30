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
    /// 转发时为原信在同一邮箱中的标识（不含 `.eml`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<String>,
}

/// 全部未发送的新邮件，最近编辑的在前。
pub fn list(dir: &Path) -> Result<Vec<(String, NewDraft)>, Error> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let forward = match conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
        0 => return Ok(Vec::new()),
        1 => "NULL",
        2 => "forward",
        v => return Err(Error::Version(v)),
    };
    let mut query = conn.prepare(&format!(
        "SELECT id, recipient, cc, subject, html, {forward} FROM new_drafts ORDER BY updated DESC"
    ))?;
    Ok(query
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                NewDraft {
                    to: r.get(1)?,
                    cc: r.get(2)?,
                    subject: r.get(3)?,
                    html: r.get(4)?,
                    forward: r.get(5)?,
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
            upgrade(&tx)?;
        }
        1 => upgrade(&tx)?,
        2 => (),
        v => return Err(Error::Version(v)),
    }
    if let Some(old) = previous
        && tx.execute(
            "DELETE FROM new_drafts WHERE id=?1 AND recipient=?2 AND cc=?3 AND subject=?4 AND html=?5 AND forward IS ?6",
            params![id, old.to, old.cc, old.subject, old.html, old.forward],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    if let Some(new) = next
        && tx.execute(
            "INSERT INTO new_drafts (id, recipient, cc, subject, html, updated, forward)
             SELECT ?1, ?2, ?3, ?4, ?5, coalesce(max(updated), 0) + 1, ?6 FROM new_drafts WHERE true
             ON CONFLICT(id) DO NOTHING",
            params![id, new.to, new.cc, new.subject, new.html, new.forward],
        )? == 0
    {
        return Err(Error::DraftConflict);
    }
    tx.commit()?;
    Ok(())
}

/// 版本 2：记录转发的原信。
fn upgrade(tx: &rusqlite::Transaction<'_>) -> Result<(), Error> {
    tx.execute_batch("ALTER TABLE new_drafts ADD COLUMN forward TEXT; PRAGMA user_version=2;")?;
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
        let forward = NewDraft {
            forward: Some("gm-1".into()),
            ..old.clone()
        };
        save(dir, "old", Some(&old), Some(&forward)).unwrap();
        assert_eq!(list(dir).unwrap(), vec![("old".into(), forward)]);
    }
}
