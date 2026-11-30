//! 本地全文搜索：SQLite FTS5 的 trigram 索引与邮件在同一事务中更新。
//!
//! trigram 按三个字符切分，英文和中文都可以按任意子串查找，不需要分词器。
//! 不足三个字符的词（例如“合同”）无法走索引，改用 LIKE 逐条比对。
use super::Error;
use mail_core::Email;
use rusqlite::{Connection, Transaction, params, params_from_iter};
use std::collections::BTreeSet;

/// 单封正文最多索引的字符数，避免超长新闻信撑大数据库。
const MAX_BODY_CHARS: usize = 100_000;
/// 摘要在第一个命中之前保留的字符数和摘要总长。
const SNIPPET_BEFORE: usize = 40;
const SNIPPET_CHARS: usize = 160;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS search_docs (id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, ts INTEGER);
CREATE VIRTUAL TABLE IF NOT EXISTS search_text USING fts5(subject, people, body, tokenize='trigram');";

/// 参与索引的邮件内容。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub subject: String,
    /// 发件人、收件人和抄送人的名字与地址。
    pub people: String,
    pub body: String,
    pub timestamp: Option<i64>,
}

impl From<&Email> for Document {
    fn from(email: &Email) -> Self {
        let people = std::iter::once(&email.from)
            .chain(&email.to)
            .chain(&email.cc)
            .map(|m| m.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Self {
            subject: email.subject.clone(),
            people,
            body: email.body.chars().take(MAX_BODY_CHARS).collect(),
            timestamp: email.timestamp,
        }
    }
}

/// 摘要中的一段文字；`hit` 为真表示与搜索词相符，界面应突出显示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub hit: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// 邮件在邮箱数据库中的键（含 `.eml`）。
    pub key: String,
    pub timestamp: Option<i64>,
    pub subject: String,
    /// 正文中第一个命中附近的文字；只有主题或人名命中时取正文开头。
    pub snippet: Vec<Segment>,
}

pub(crate) fn install(tx: &Transaction<'_>) -> Result<(), Error> {
    tx.execute_batch(SCHEMA)?;
    let mut rows = Vec::new();
    {
        let mut query = tx.prepare("SELECT key, mime FROM messages")?;
        let mut cursor = query.query([])?;
        while let Some(row) = cursor.next()? {
            rows.push((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?));
            if rows.len() == 256 {
                for (key, mime) in rows.drain(..) {
                    index(tx, &key, &mime)?;
                }
            }
        }
    }
    for (key, mime) in rows {
        index(tx, &key, &mime)?;
    }
    Ok(())
}

/// 写入或替换一封邮件的索引。无法解析的邮件桌面端也不显示，只移除旧索引。
pub(crate) fn index(conn: &Connection, key: &str, mime: &[u8]) -> Result<(), Error> {
    remove(conn, key)?;
    if let Ok(email) = Email::parse(mime) {
        add(conn, key, &Document::from(&email))?;
    }
    Ok(())
}

fn add(conn: &Connection, key: &str, doc: &Document) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO search_docs (key, ts) VALUES (?1, ?2)",
        params![key, doc.timestamp],
    )?;
    conn.execute(
        "INSERT INTO search_text (rowid, subject, people, body) VALUES (last_insert_rowid(), ?1, ?2, ?3)",
        params![doc.subject, doc.people, doc.body],
    )?;
    Ok(())
}

pub(crate) fn remove(conn: &Connection, key: &str) -> Result<(), Error> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM search_docs WHERE key=?1", [key], |r| {
            r.get(0)
        })
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })?;
    if let Some(id) = id {
        conn.execute("DELETE FROM search_text WHERE rowid=?1", [id])?;
        conn.execute("DELETE FROM search_docs WHERE id=?1", [id])?;
    }
    Ok(())
}

/// 把搜索框的输入拆成词：空白分隔，双引号内的空白保留为同一个词。
pub fn terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in query.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                terms.push(std::mem::take(&mut current));
            }
            c if c.is_whitespace() && !quoted => terms.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    terms.push(current);
    let mut seen = BTreeSet::new();
    terms
        .into_iter()
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty() && seen.insert(t.to_lowercase()))
        .collect()
}

fn like_pattern(term: &str) -> String {
    let mut pattern = String::from("%");
    for c in term.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// 所有词都必须出现在主题、人名或正文中（不区分大小写），结果按时间从新到旧排列。
pub(crate) fn run(
    conn: &Connection,
    query: &str,
    limit: usize,
    skip: &dyn Fn(&str) -> bool,
) -> Result<Vec<Hit>, Error> {
    let terms = terms(query);
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let (long, short): (Vec<&String>, Vec<&String>) =
        terms.iter().partition(|t| t.chars().count() >= 3);
    let mut conditions = Vec::new();
    let mut values = Vec::new();
    if !long.is_empty() {
        conditions.push("search_text MATCH ?".to_owned());
        values.push(
            long.iter()
                .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" AND "),
        );
    }
    for term in short {
        conditions.push(
            "(search_text.subject LIKE ? ESCAPE '\\' OR search_text.people LIKE ? ESCAPE '\\' \
             OR search_text.body LIKE ? ESCAPE '\\')"
                .to_owned(),
        );
        let pattern = like_pattern(term);
        values.extend([pattern.clone(), pattern.clone(), pattern]);
    }
    let sql = format!(
        "SELECT d.key, d.ts, search_text.body, search_text.subject FROM search_text JOIN search_docs d ON d.id = search_text.rowid \
         WHERE {} ORDER BY d.ts IS NULL, d.ts DESC, d.id DESC",
        conditions.join(" AND ")
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values))?;
    let mut hits = Vec::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        if skip(&key) {
            continue;
        }
        let body: String = row.get(2)?;
        hits.push(Hit {
            key,
            timestamp: row.get(1)?,
            subject: row.get(3)?,
            snippet: snippet(&body, &terms),
        });
        if hits.len() == limit {
            break;
        }
    }
    Ok(hits)
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// 截取第一个命中附近的正文，空白合并为一个空格，标出所有命中的词。
pub fn snippet(body: &str, terms: &[String]) -> Vec<Segment> {
    let mut chars = Vec::new();
    for c in body.chars() {
        if c.is_whitespace() {
            if chars.last().is_some_and(|&last: &char| last != ' ') {
                chars.push(' ');
            }
        } else {
            chars.push(c);
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
    }
    let folded: Vec<char> = chars.iter().copied().map(fold).collect();
    let mut hit = vec![false; chars.len()];
    for term in terms {
        let needle: Vec<char> = term.chars().map(fold).collect();
        if needle.is_empty() || needle.len() > folded.len() {
            continue;
        }
        for start in 0..=folded.len() - needle.len() {
            if folded[start..start + needle.len()] == needle[..] {
                hit[start..start + needle.len()].fill(true);
            }
        }
    }
    let first = hit.iter().position(|&h| h).unwrap_or(0);
    let mut start = first.saturating_sub(SNIPPET_BEFORE);
    // 英文从词首开始；附近没有空格（例如中文）时保持原位置。
    if let Some(space) = (start > 0)
        .then(|| chars[start..first].iter().position(|&c| c == ' '))
        .flatten()
    {
        start += space + 1;
    }
    let mut end = (start + SNIPPET_CHARS).min(chars.len());
    while end < chars.len() && hit[end] {
        end += 1;
    }
    let mut segments: Vec<Segment> = Vec::new();
    if start > 0 {
        segments.push(Segment {
            text: "…".into(),
            hit: false,
        });
    }
    for i in start..end {
        match segments.last_mut() {
            Some(last) if last.hit == hit[i] && last.text != "…" => last.text.push(chars[i]),
            _ => segments.push(Segment {
                text: chars[i].to_string(),
                hit: hit[i],
            }),
        }
    }
    if end < chars.len() {
        match segments.last_mut() {
            Some(last) if !last.hit => last.text.push('…'),
            _ => segments.push(Segment {
                text: "…".into(),
                hit: false,
            }),
        }
    }
    segments
}

/// 没有数据库的邮件（样例目录、命令行打开的 `.eml`）使用内存中的同一种索引。
pub struct MemoryIndex(Connection);

impl MemoryIndex {
    pub fn new() -> Result<Self, Error> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self(conn))
    }

    pub fn add(&self, key: &str, doc: &Document) -> Result<(), Error> {
        remove(&self.0, key)?;
        add(&self.0, key, doc)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>, Error> {
        run(&self.0, query, limit, &|_| false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(segments: &[Segment]) -> String {
        segments
            .iter()
            .map(|s| {
                if s.hit {
                    format!("[{}]", s.text)
                } else {
                    s.text.clone()
                }
            })
            .collect()
    }

    #[test]
    fn splits_terms_and_keeps_quoted_phrases() {
        assert_eq!(
            terms(r#"  pilot  "next  Tuesday" PILOT 合同"#),
            vec!["pilot", "next Tuesday", "合同"]
        );
        assert!(terms(" \"\" ").is_empty());
    }

    #[test]
    fn snippet_marks_every_occurrence_near_the_first_hit() {
        let body = format!(
            "{}\n\nThe Pilot   discount is 10%. pilot again",
            "intro ".repeat(20)
        );
        let s = text(&snippet(&body, &["pilot".into(), "10%".into()]));
        assert!(s.starts_with('…'), "{s}");
        assert!(
            s.contains("The [Pilot] discount is [10%]. [pilot] again"),
            "{s}"
        );
        assert_eq!(text(&snippet("短文本", &["无关".into()])), "短文本");
        assert_eq!(text(&snippet("合同条款", &["合同".into()])), "[合同]条款");
    }

    #[test]
    fn memory_index_requires_every_term_and_orders_newest_first() {
        let index = MemoryIndex::new().unwrap();
        let doc = |subject: &str, body: &str, ts: i64| Document {
            subject: subject.into(),
            people: "Maya Patel <maya@example.com>".into(),
            body: body.into(),
            timestamp: Some(ts),
        };
        index
            .add("old", &doc("Pilot pricing", "Can we get 10% off?", 1))
            .unwrap();
        index
            .add(
                "new",
                &doc("Re: Pilot pricing", "最多优惠 5%，合同下周发。", 2),
            )
            .unwrap();
        index
            .add("other", &doc("Lunch", "See you at noon", 3))
            .unwrap();
        let keys = |q: &str| -> Vec<String> {
            index
                .search(q, 10)
                .unwrap()
                .into_iter()
                .map(|h| h.key)
                .collect()
        };
        assert_eq!(keys("pilot"), vec!["new", "old"]);
        assert_eq!(keys("PILOT 10%"), vec!["old"]);
        assert_eq!(keys("合同"), vec!["new"]);
        assert_eq!(keys("maya noon"), vec!["other"]);
        assert_eq!(keys("5%"), vec!["new"]);
        assert_eq!(keys("_"), Vec::<String>::new());
        assert_eq!(keys("\"can we\""), vec!["old"]);
        assert!(keys("pilot lunch").is_empty());
        index.add("old", &doc("Changed", "nothing", 1)).unwrap();
        assert_eq!(keys("pilot"), vec!["new"]);
        assert_eq!(index.search("pilot", 1).unwrap().len(), 1);
    }
}
