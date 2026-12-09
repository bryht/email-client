//! 本地全文搜索：在左栏输入，结果按时间排列，点一条结果即在对话时间线中打开该原信。
use crate::collection::{MessageKey, Messages, Source};
use crate::lang::tr;
use dioxus::prelude::*;
use mail_core::Email;
use mail_store::search::{Document, MemoryIndex, Segment};
use std::path::PathBuf;

/// 每个邮箱最多取的结果数，也是合并后显示的总数上限。
pub const LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub key: MessageKey,
    pub timestamp: Option<i64>,
    pub snippet: Vec<Segment>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub query: String,
    pub found: Vec<Found>,
    /// 读取失败的邮箱，其余邮箱的结果照常显示。
    pub errors: Vec<String>,
}

/// 后台线程需要的输入。邮件列表用 `Arc` 共享，查看哪些邮箱有数据库、为没有索引的邮箱建内存索引
/// 都在后台线程中进行，不占用界面线程。
pub struct Request {
    query: String,
    /// 各邮箱的名称和目录；隐藏的邮箱占位为 `None`，不查询。
    sources: Vec<(String, Option<Option<PathBuf>>)>,
    mail: Messages,
}

impl Request {
    /// 只搜索显示中的邮箱（`shown`），隐藏的邮箱占位但不查询，结果的来源序号保持不变。
    pub fn new(query: &str, sources: &[Source], shown: &[bool], mail: &Messages) -> Self {
        let sources = sources
            .iter()
            .enumerate()
            .map(|(i, source)| {
                let label = source.account.as_ref().map_or_else(
                    || tr("当前邮箱", "This mailbox").to_owned(),
                    |a| a.address().to_owned(),
                );
                let dir = crate::collection::is_shown(shown, i).then(|| source.directory.clone());
                (label, dir)
            })
            .collect();
        Self {
            query: query.trim().to_owned(),
            sources,
            mail: mail.clone(),
        }
    }

    /// 在后台线程运行：各邮箱分别查询，再按时间从新到旧合并。
    pub fn run(self) -> Outcome {
        let mut found = Vec::new();
        let mut errors = Vec::new();
        // 有数据库的邮箱只用路径查询；没有索引的邮箱用已加载的邮件建内存索引。
        let mut indexed = Vec::new();
        let mut loaded: Vec<(MessageKey, Document)> = Vec::new();
        for (i, (label, dir)) in self.sources.iter().enumerate() {
            let Some(dir) = dir else {
                indexed.push((label, None));
                continue;
            };
            let has_index = dir
                .as_deref()
                .is_some_and(|dir| mail_store::has_search_index(dir).unwrap_or(true));
            indexed.push((label, has_index.then(|| dir.clone()).flatten()));
            if !has_index {
                loaded.extend(
                    self.mail
                        .keys
                        .iter()
                        .zip(self.mail.emails.iter())
                        .filter(|(key, _)| key.source == i)
                        .map(|(key, email)| (key.clone(), Document::from(email))),
                );
            }
        }
        for (source, (label, dir)) in indexed.into_iter().enumerate() {
            let Some(dir) = dir else { continue };
            match mail_store::search(&dir, &self.query, LIMIT) {
                Ok(hits) => found.extend(hits.into_iter().flatten().map(|hit| {
                    Found {
                        key: MessageKey {
                            source,
                            // 与 load_mailbox 相同：逻辑键去掉最后的扩展名。
                            id: hit
                                .key
                                .rsplit_once('.')
                                .map_or(hit.key.as_str(), |(id, _)| id)
                                .to_owned(),
                        },
                        timestamp: hit.timestamp,
                        snippet: hit.snippet,
                    }
                })),
                Err(e) => errors.push(format!("{label}：{e}")),
            }
        }
        if !loaded.is_empty() {
            let memory = MemoryIndex::new().and_then(|index| {
                for (n, (_, doc)) in loaded.iter().enumerate() {
                    index.add(&n.to_string(), doc)?;
                }
                index.search(&self.query, LIMIT)
            });
            match memory {
                Ok(hits) => found.extend(hits.into_iter().filter_map(|hit| {
                    let (key, _) = loaded.get(hit.key.parse::<usize>().ok()?)?;
                    Some(Found {
                        key: key.clone(),
                        timestamp: hit.timestamp,
                        snippet: hit.snippet,
                    })
                })),
                Err(e) => errors.push(e.to_string()),
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.timestamp.unwrap_or(i64::MIN)));
        found.truncate(LIMIT);
        Outcome {
            query: self.query,
            found,
            errors,
        }
    }
}

/// 结果对应的邮件：按人列表中的一封（按序号），或文件夹区中的一封。
#[derive(Clone)]
pub(crate) enum Hit {
    Mail(usize),
    /// `filed` 中的序号。
    Filed(usize),
}

impl Hit {
    pub(crate) fn resolve(
        key: &MessageKey,
        keys: &[MessageKey],
        filed: &[crate::folders::Item],
    ) -> Option<Self> {
        keys.iter()
            .position(|k| k == key)
            .map(Self::Mail)
            .or_else(|| {
                filed
                    .iter()
                    .position(|item| item.key == *key)
                    .map(Self::Filed)
            })
    }
}

fn day(email: &Email) -> String {
    crate::dates::short(email.date.as_deref())
}

#[derive(Props, Clone, PartialEq)]
pub struct ResultsProps {
    /// None 表示正在搜索。
    pub outcome: Option<Outcome>,
    pub emails: std::sync::Arc<Vec<Email>>,
    pub keys: std::sync::Arc<Vec<MessageKey>>,
    pub origins: Vec<crate::accounts::Mark>,
    /// 自己的地址和别名：自己发出的邮件显示“我 → 收件人”。
    #[props(default)]
    pub me: Vec<String>,
    /// 当前在时间线中打开的结果。
    pub focus: Option<MessageKey>,
    pub on_open: EventHandler<usize>,
    /// 文件夹区中的邮件：本地搜索包含归档，命中时在阅读区单独打开。
    pub filed: Vec<crate::folders::Item>,
    /// 当前在阅读区打开的文件夹区邮件。
    pub picked: Option<MessageKey>,
    /// 按来源邮箱给出的地址，只有一个邮箱时为空。
    pub source_labels: Vec<crate::accounts::Mark>,
    pub on_open_filed: EventHandler<MessageKey>,
    /// 有可连接的账号时提供“在服务器上搜索更早邮件”。
    pub can_search_server: bool,
    /// 正在同步或在服务器上搜索。
    pub busy: bool,
    /// 上一次服务器搜索的（搜索词, 结果说明）。
    pub server_status: Option<(String, String)>,
    pub on_search_server: EventHandler<()>,
}

#[component]
pub fn Results(props: ResultsProps) -> Element {
    let Some(outcome) = props.outcome else {
        return rsx! { section { class:"conv-list", div { class:"conv-list-title", {tr("正在搜索…", "Searching…")} } } };
    };
    // 结果指向的邮件可能已在同步中删除，或是没有显示在时间线的草稿。
    let rows: Vec<(Hit, Found)> = outcome
        .found
        .into_iter()
        .filter_map(|f| {
            let hit = Hit::resolve(&f.key, &props.keys, &props.filed)?;
            Some((hit, f))
        })
        .collect();
    let title = t!("搜索结果 · {} 封", "Search results · {}", rows.len());
    rsx! {
        section { class: "conv-list", id:"ld-search-results", aria_label:"{title}",
            div { class: "conv-list-title", "{title}" }
            for error in outcome.errors.iter() { p { class:"send-status error", {t!("搜索失败：{error}", "Search failed: {error}")} } }
            if rows.is_empty() {
                p { class:"search-empty", {t!("本机已同步的邮件中没有包含“{}”的邮件。", "No synced message on this computer contains “{}”.", outcome.query)} }
            }
            for (hit, found) in rows {
                {
                    let (email, folder, origin) = match &hit {
                        Hit::Mail(index) => (&props.emails[*index], None, props.origins.get(*index)),
                        Hit::Filed(i) => { let item = &props.filed[*i]; (&item.email, Some(item.folder), props.source_labels.get(item.key.source)) }
                    };
                    let selected = match &hit {
                        Hit::Mail(_) => props.picked.is_none() && props.focus.as_ref() == Some(&found.key),
                        Hit::Filed(_) => props.picked.as_ref() == Some(&found.key),
                    };
                    let (on_open, on_open_filed) = (props.on_open, props.on_open_filed);
                    let open = {
                        let (hit, key) = (hit.clone(), found.key.clone());
                        move || match &hit {
                            Hit::Mail(index) => on_open.call(*index),
                            Hit::Filed(_) => on_open_filed.call(key.clone()),
                        }
                    };
                    let open_key = open.clone();
                    let (sent, who) = crate::inbox::counterpart(email, &props.me);
                    rsx! {
                        div {
                            key: "{found.key.source}:{found.key.id}",
                            class: if selected { "search-row selected" } else { "search-row" },
                            role: "button", tabindex: "0",
                            aria_label: if sent { t!("打开我发给 {who} 的邮件：{}", "Open my message to {who}: {}", email.subject) } else { t!("打开 {who} 的邮件：{}", "Open message from {who}: {}", email.subject) },
                            onkeydown: move |event| {
                                if event.key() == Key::Named(NamedKey::Enter) || event.key() == Key::Character(" ".into()) { event.prevent_default(); open_key(); }
                            },
                            onclick: move |_| open(),
                            div { class:"search-head",
                                span { class:"conv-names", crate::inbox::DirectionMark { sent } if sent { {t!("我 → {who}", "Me → {who}")} } else { "{who}" } }
                                span { class:"conv-date", "{day(email)}" }
                            }
                            div { class:"search-subject", "{email.subject}" }
                            if let Some(folder) = folder { span { class:"tag", "{folder.label()}" } }
                            div { class:"search-snippet",
                                for (n, segment) in found.snippet.iter().enumerate() {
                                    if segment.hit { mark { key:"{n}", "{segment.text}" } } else { span { key:"{n}", "{segment.text}" } }
                                }
                            }
                            if let Some(origin) = origin { div { class:"ai-note msg-origin", span { {tr("来源邮箱", "Received in")} } crate::account_view::AccountTag { mark: origin.clone() } } }
                        }
                    }
                }
            }
            if props.can_search_server {
                div { class: "search-server",
                    button { class: "ghost small", disabled: props.busy,
                        onclick: move |_| props.on_search_server.call(()),
                        if props.busy { {tr("正在服务器上搜索……", "Searching the server…")} } else { {tr("在服务器上搜索更早邮件", "Search older mail on the server")} } }
                    if let Some((query, status)) = props.server_status.as_ref().filter(|(q, _)| *q == outcome.query) {
                        p { class: "ai-note", role: "status", aria_label: t!("服务器搜索：{query}", "Server search: {query}"), "{status}" }
                    }
                }
            } else {
                p { class:"ai-note search-scope", {tr("只搜索本机已同步的邮件。", "Only mail synced to this computer is searched.")} }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::Batch;
    use mail_store::Store;

    fn email(subject: &str, body: &str, date: &str) -> Vec<u8> {
        format!("From: Maya <maya@example.com>\r\nTo: lin@example.com\r\nSubject: {subject}\r\nDate: {date}\r\n\r\n{body}").into_bytes()
    }

    #[test]
    fn merges_indexed_and_loaded_mailboxes_newest_first() {
        let synced = tempfile::tempdir().unwrap();
        let mut store = Store::open(synced.path()).unwrap();
        let update = store.begin_folder().unwrap();
        let older = email(
            "Pilot",
            "first pilot note",
            "Mon, 2 Mar 2026 09:00:00 +0000",
        );
        update.insert("graph.id.eml", &older).unwrap();
        update.commit().unwrap();
        let plain = tempfile::tempdir().unwrap();
        let sources = vec![
            Source {
                account: None,
                directory: Some(synced.path().to_owned()),
                signature: String::new(),
            },
            Source {
                account: None,
                directory: Some(plain.path().to_owned()),
                signature: String::new(),
            },
        ];
        let newer = email("Re: Pilot", "second", "Tue, 3 Mar 2026 09:00:00 +0000");
        let batches: Vec<Batch> = vec![
            vec![(Email::parse(&older).unwrap(), "graph.id".into())],
            vec![(Email::parse(&newer).unwrap(), "sample".into())],
        ];
        let mail = Messages::collect(&batches, &[]);
        let outcome = Request::new(" PILOT ", &sources, &[], &mail).run();
        assert!(outcome.errors.is_empty());
        assert_eq!(outcome.query, "PILOT");
        let keys: Vec<_> = outcome.found.iter().map(|f| f.key.clone()).collect();
        assert_eq!(keys, vec![mail.keys[1].clone(), mail.keys[0].clone()]);
        assert!(
            outcome.found[1]
                .snippet
                .iter()
                .any(|s| s.hit && s.text == "pilot")
        );
        assert!(
            Request::new("second note", &sources, &[], &mail)
                .run()
                .found
                .is_empty()
        );
        // 隐藏第一个邮箱：只剩第二个邮箱的结果，序号仍指向第二个邮箱。
        let only_second = Messages::collect(&batches, &[false, true]);
        let outcome = Request::new("pilot", &sources, &[false, true], &only_second).run();
        let keys: Vec<_> = outcome.found.iter().map(|f| f.key.clone()).collect();
        assert_eq!(keys, vec![mail.keys[1].clone()]);
    }
}
