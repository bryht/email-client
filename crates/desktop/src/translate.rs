//! 来信翻译：把清洗后的正文 HTML 拆成一段段文字交给 AI 译成界面语言，再放回原处。
//!
//! 只替换文字，标签原样保留，所以表格、样式、图片和链接都不变。
//! 一段文字通常是一个段落或单元格：块级标签（`p`、`div`、`td`、`li` 等）之间的文字和行内标签。
//! 段内的行内标签（粗体、链接、换行等）换成编号标记 `<1>`、`</1>`、`<2/>` 交给模型，
//! 译文中的标记再换回原来的标签；模型弄丢或多出标记时，这一段改为去掉段内格式的纯文字。

use crate::ai_panel::AiSettings;
use crate::collection::MessageKey;
use crate::lang::{Lang, tr};
use crate::mail_html::{decode_entities, escape};
use dioxus::prelude::*;
use futures_util::StreamExt;
use std::collections::HashMap;

/// 一次请求最多交给模型的文字（字符数）。长邮件分几次请求，译好一批显示一批。
const BATCH_CHARS: usize = 4000;

/// 段内保留为编号标记的行内标签。其他标签都算作段落边界。
const INLINE: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "big", "cite", "code", "del", "dfn", "em", "font", "i", "ins",
    "kbd", "label", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup",
    "time", "tt", "u", "var", "br", "img", "wbr",
];

/// 没有结束标签的元素。
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 内容不是正文文字的元素，整体原样保留。
const RAW_TEXT: &[&str] = &["style", "script", "textarea", "title"];

/// 不到这么长的文字不拆开，超过后在段内换行处拆成几段，让每次请求不至于太大。
const LONG_PIECE: usize = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Open,
    Close,
    Void,
}

#[derive(Debug, Clone, Copy)]
enum Token<'a> {
    Text(&'a str),
    Tag {
        raw: &'a str,
        name: &'a str,
        kind: Kind,
    },
    /// 注释、`<style>` 等，原样保留。
    Other(&'a str),
}

impl<'a> Token<'a> {
    fn raw(&self) -> &'a str {
        match *self {
            Token::Text(s) | Token::Other(s) => s,
            Token::Tag { raw, .. } => raw,
        }
    }

    fn is_inline(&self) -> bool {
        match *self {
            Token::Text(_) => true,
            Token::Tag { name, .. } => INLINE.iter().any(|t| t.eq_ignore_ascii_case(name)),
            Token::Other(_) => false,
        }
    }

    fn is_blank(&self) -> bool {
        matches!(self, Token::Text(s) if decode_entities(s).trim().is_empty())
    }

    fn is_meaningful(&self) -> bool {
        matches!(self, Token::Text(s) if s.chars().any(char::is_alphabetic))
    }

    fn is_void(&self) -> bool {
        matches!(
            self,
            Token::Tag {
                kind: Kind::Void,
                ..
            }
        )
    }

    fn is_br(&self) -> bool {
        matches!(self, Token::Tag { name, .. } if name.eq_ignore_ascii_case("br"))
    }
}

/// 找到标签结尾的 `>`，跳过引号中的内容。
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    (0..h.len().saturating_sub(n.len()) + 1).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn tokenize(html: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            tokens.push(Token::Text(rest));
            break;
        };
        if lt > 0 {
            tokens.push(Token::Text(&rest[..lt]));
            rest = &rest[lt..];
        }
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(rest.len(), |i| i + 3);
            tokens.push(Token::Other(&rest[..end]));
            rest = &rest[end..];
            continue;
        }
        let next = rest[1..].chars().next();
        let is_tag = next.is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let Some(end) = is_tag.then(|| tag_end(rest)).flatten() else {
            // 不是标签的 `<`：当作文字。
            let next_lt = rest[1..].find('<').map_or(rest.len(), |i| i + 1);
            tokens.push(Token::Text(&rest[..next_lt]));
            rest = &rest[next_lt..];
            continue;
        };
        let raw = &rest[..=end];
        rest = &rest[end + 1..];
        let closing = raw.starts_with("</");
        let body = &raw[if closing { 2 } else { 1 }..];
        let name_len = body
            .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .unwrap_or(body.len());
        let name = &body[..name_len];
        if name.starts_with('!') || name.is_empty() {
            tokens.push(Token::Other(raw));
            continue;
        }
        let kind = if closing {
            Kind::Close
        } else if raw.ends_with("/>") || VOID.iter().any(|v| v.eq_ignore_ascii_case(name)) {
            Kind::Void
        } else {
            Kind::Open
        };
        if kind == Kind::Open && RAW_TEXT.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            // 连同内容和结束标签一起保留。
            let close = format!("</{name}");
            let end = find_ignore_case(rest, &close)
                .map(|i| i + rest[i..].find('>').map_or(rest.len() - i, |j| j + 1))
                .unwrap_or(rest.len());
            let len = raw.len() + end;
            let start = html.len() - rest.len() - raw.len();
            tokens.push(Token::Other(&html[start..start + len]));
            rest = &rest[end..];
            continue;
        }
        tokens.push(Token::Tag { raw, name, kind });
    }
    tokens
}

/// 在一段行内内容中配对开始和结束标签：返回 (开始, 结束) 的位置。
fn pairs(tokens: &[Token<'_>]) -> Vec<(usize, usize)> {
    let mut open: Vec<(usize, &str)> = Vec::new();
    let mut found = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        if let Token::Tag { name, kind, .. } = *t {
            match kind {
                Kind::Open => open.push((i, name)),
                Kind::Close => {
                    if let Some(at) = open.iter().rposition(|(_, n)| n.eq_ignore_ascii_case(name)) {
                        found.push((open[at].0, i));
                        open.remove(at);
                    }
                }
                Kind::Void => {}
            }
        }
    }
    found
}

/// 段内一个编号标记代表的原标签。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Slot {
    open: Option<String>,
    close: Option<String>,
    void: Option<String>,
}

/// 一段要翻译的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    /// 原文 HTML，没有译文时原样放回。
    original: String,
    /// 交给模型的文字：已解码、去掉首尾空白，行内标签换成编号标记。
    text: String,
    lead: String,
    trail: String,
    /// 第 n 个标记（从 1 开始）对应 `slots[n - 1]`。
    slots: Vec<Slot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Markup(String),
    Piece(Piece),
}

/// 拆好的正文：标签原样保留，文字可以逐段替换为译文。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    parts: Vec<Part>,
}

impl Document {
    /// 拆分清洗后的正文 HTML（[`crate::mail_html::sanitize_email`] 的结果）。
    pub fn parse(sanitized: &str) -> Self {
        let tokens = tokenize(sanitized);
        let mut doc = Document::default();
        let mut start = 0;
        let mut pre = 0usize;
        for (i, t) in tokens.iter().enumerate() {
            if t.is_inline() {
                continue;
            }
            doc.run(&tokens[start..i], pre > 0);
            if let Token::Tag { name, kind, .. } = *t
                && name.eq_ignore_ascii_case("pre")
            {
                match kind {
                    Kind::Open => pre += 1,
                    Kind::Close => pre = pre.saturating_sub(1),
                    Kind::Void => {}
                }
            }
            doc.markup(t.raw());
            start = i + 1;
        }
        doc.run(&tokens[start..], pre > 0);
        doc
    }

    fn markup(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        if let Some(Part::Markup(last)) = self.parts.last_mut() {
            last.push_str(raw);
        } else {
            self.parts.push(Part::Markup(raw.to_owned()));
        }
    }

    /// 一串文字和行内标签（两个块级标签之间）。
    fn run(&mut self, run: &[Token<'_>], pre: bool) {
        let text = |t: &Token<'_>| matches!(t, Token::Text(_)) && !t.is_blank();
        let (true, Some(mut first), Some(mut last)) = (
            run.iter().any(Token::is_meaningful),
            run.iter().position(text),
            run.iter().rposition(text),
        ) else {
            for t in run {
                self.markup(t.raw());
            }
            return;
        };
        // 段内的标签要成对：开始或结束标签在段内，另一半也收进来。
        let pairs = pairs(run);
        loop {
            let (f, l) = (first, last);
            for &(o, c) in &pairs {
                if (first..=last).contains(&o) || (first..=last).contains(&c) {
                    first = first.min(o);
                    last = last.max(c);
                }
            }
            if (f, l) == (first, last) {
                break;
            }
        }
        for t in &run[..first] {
            self.markup(t.raw());
        }
        // 在不被任何成对标签跨过的换行处拆开：空一行处总是拆开，太长时在任一换行处拆开。
        let crosses = |k: usize| pairs.iter().any(|&(o, c)| o < k && k < c);
        let mut from = first;
        let mut len = 0;
        for k in first..=last {
            match run[k] {
                Token::Text(s) => len += s.len(),
                ref t if t.is_br() && !crosses(k) => {
                    let paragraph = run[k + 1..=last]
                        .iter()
                        .find(|t| !t.is_blank())
                        .is_some_and(Token::is_br);
                    if paragraph || len > LONG_PIECE {
                        self.piece(&run[from..k], pre);
                        self.markup(t.raw());
                        from = k + 1;
                        len = 0;
                    }
                }
                _ => {}
            }
        }
        self.piece(&run[from..=last], pre);
        for t in &run[last + 1..] {
            self.markup(t.raw());
        }
    }

    fn piece(&mut self, tokens: &[Token<'_>], pre: bool) {
        // 首尾的空白和换行、图片等不需要翻译，留在段外。
        let edge = |t: &Token<'_>| t.is_blank() || t.is_void();
        let start = tokens.iter().position(|t| !edge(t)).unwrap_or(tokens.len());
        let end = tokens
            .iter()
            .rposition(|t| !edge(t))
            .map_or(start, |i| i + 1);
        for t in &tokens[..start] {
            self.markup(t.raw());
        }
        let inner = &tokens[start..end];
        if !inner.iter().any(Token::is_meaningful) {
            for t in inner {
                self.markup(t.raw());
            }
        } else {
            self.parts.push(Part::Piece(Piece::new(inner, pre)));
        }
        for t in &tokens[end..] {
            self.markup(t.raw());
        }
    }

    /// 要翻译的文字，按顺序。
    pub fn pieces(&self) -> Vec<String> {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Piece(p) => Some(p.text.clone()),
                Part::Markup(_) => None,
            })
            .collect()
    }

    /// 放回译文，得到 HTML。`translations` 与 [`Document::pieces`] 一一对应，
    /// 缺少或为 `None` 的一段保留原文。
    pub fn render(&self, translations: &[Option<String>]) -> String {
        let mut out = String::new();
        let mut n = 0;
        for part in &self.parts {
            match part {
                Part::Markup(m) => out.push_str(m),
                Part::Piece(p) => {
                    match translations.get(n).and_then(Option::as_deref) {
                        Some(t) => out.push_str(&p.restore(t)),
                        None => out.push_str(&p.original),
                    }
                    n += 1;
                }
            }
        }
        out
    }
}

/// 合并连续空白（`<pre>` 中除外），HTML 显示时本来就是一个空格。
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_ascii_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

impl Piece {
    fn new(tokens: &[Token<'_>], pre: bool) -> Self {
        let mut slots: Vec<Slot> = Vec::new();
        let mut closing: HashMap<usize, usize> = HashMap::new();
        for (o, c) in pairs(tokens) {
            closing.insert(c, o);
        }
        let mut id_at: HashMap<usize, usize> = HashMap::new();
        let mut source = String::new();
        let mut original = String::new();
        for (i, t) in tokens.iter().enumerate() {
            original.push_str(t.raw());
            match *t {
                Token::Text(s) => {
                    let text = decode_entities(s);
                    source.push_str(&if pre { text } else { collapse(&text) });
                }
                Token::Tag { raw, kind, .. } => {
                    let paired = closing.get(&i).and_then(|o| id_at.get(o)).copied();
                    let id = match paired {
                        Some(id) => id,
                        None => {
                            slots.push(Slot::default());
                            slots.len()
                        }
                    };
                    id_at.insert(i, id);
                    let slot = &mut slots[id - 1];
                    match kind {
                        Kind::Open => {
                            slot.open = Some(raw.to_owned());
                            source.push_str(&format!("<{id}>"));
                        }
                        Kind::Close => {
                            slot.close = Some(raw.to_owned());
                            source.push_str(&format!("</{id}>"));
                        }
                        Kind::Void => {
                            slot.void = Some(raw.to_owned());
                            source.push_str(&format!("<{id}/>"));
                        }
                    }
                }
                Token::Other(_) => {}
            }
        }
        if !pre {
            source = collapse(&source);
        }
        let text = source.trim();
        let lead_len = source.len() - source.trim_start().len();
        let lead = source[..lead_len].to_owned();
        let trail = source[lead_len + text.len()..].to_owned();
        Piece {
            original,
            text: text.to_owned(),
            lead,
            trail,
            slots,
        }
    }

    /// 用译文换回 HTML。标记不完整时改为去掉段内格式的纯文字，但保留跨段标签的另一半。
    fn restore(&self, translation: &str) -> String {
        let items = markers(translation);
        let mut out = escape(&self.lead);
        if self.markers_match(&items) {
            for item in &items {
                match item {
                    Item::Text(t) => out.push_str(&escape(t)),
                    Item::Marker(id, kind) => {
                        let slot = &self.slots[id - 1];
                        let raw = match kind {
                            Kind::Open => &slot.open,
                            Kind::Close => &slot.close,
                            Kind::Void => &slot.void,
                        };
                        out.push_str(raw.as_deref().unwrap_or_default());
                    }
                }
            }
        } else {
            for slot in &self.slots {
                if let (Some(close), None) = (&slot.close, &slot.open) {
                    out.push_str(close);
                }
            }
            let mut text = String::new();
            for item in &items {
                match item {
                    Item::Text(t) => text.push_str(t),
                    // 换行在纯文字中保留为空格，免得前后两行连在一起。
                    Item::Marker(id, Kind::Void) if self.is_br(*id) => text.push(' '),
                    Item::Marker(..) => {}
                }
            }
            out.push_str(&escape(&text));
            for slot in &self.slots {
                if let (Some(open), None) = (&slot.open, &slot.close) {
                    out.push_str(open);
                }
            }
        }
        out.push_str(&escape(&self.trail));
        out
    }

    fn is_br(&self, id: usize) -> bool {
        self.slots
            .get(id.wrapping_sub(1))
            .and_then(|s| s.void.as_deref())
            .is_some_and(|raw| raw.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("<br")))
    }

    /// 每个标记恰好出现一次（换行可以增减），开始标记在对应的结束标记之前。
    fn markers_match(&self, items: &[Item]) -> bool {
        let mut seen = vec![(0usize, 0usize, 0usize); self.slots.len()];
        for item in items {
            let Item::Marker(id, kind) = *item else {
                continue;
            };
            let Some(slot) = self.slots.get(id.wrapping_sub(1)) else {
                return false;
            };
            let counts = &mut seen[id - 1];
            match kind {
                Kind::Open if slot.open.is_some() => counts.0 += 1,
                Kind::Close if slot.close.is_some() => {
                    if slot.open.is_some() && counts.0 == 0 {
                        return false;
                    }
                    counts.1 += 1;
                }
                Kind::Void if slot.void.is_some() => counts.2 += 1,
                _ => return false,
            }
        }
        self.slots
            .iter()
            .zip(&seen)
            .enumerate()
            .all(|(i, (slot, &(o, c, v)))| {
                o == usize::from(slot.open.is_some())
                    && c == usize::from(slot.close.is_some())
                    && (v == usize::from(slot.void.is_some()) || self.is_br(i + 1))
            })
    }
}

#[derive(Debug, PartialEq)]
enum Item {
    Text(String),
    Marker(usize, Kind),
}

/// 识别译文中的 `<n>`、`</n>`、`<n/>` 标记，其余都是文字。
fn markers(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(lt) = rest.find('<') {
        plain.push_str(&rest[..lt]);
        rest = &rest[lt..];
        if let Some((marker, len)) = marker_at(rest) {
            if !plain.is_empty() {
                items.push(Item::Text(std::mem::take(&mut plain)));
            }
            items.push(marker);
            rest = &rest[len..];
        } else {
            plain.push('<');
            rest = &rest[1..];
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        items.push(Item::Text(plain));
    }
    items
}

fn marker_at(s: &str) -> Option<(Item, usize)> {
    let end = s.find('>')?;
    let inner = s[1..end].trim();
    let (kind, digits) = if let Some(d) = inner.strip_prefix('/') {
        (Kind::Close, d.trim())
    } else if let Some(d) = inner.strip_suffix('/') {
        (Kind::Void, d.trim())
    } else {
        (Kind::Open, inner)
    };
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((Item::Marker(digits.parse().ok()?, kind), end + 1))
}

/// 把各段按顺序分成几批，每批的文字合计不超过 `max_chars`（单独一段超过时自成一批）。
pub fn batches(pieces: &[String], max_chars: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut size = 0;
    for (i, p) in pieces.iter().enumerate() {
        let len = p.chars().count();
        if i > start && size + len > max_chars {
            out.push(start..i);
            start = i;
            size = 0;
        }
        size += len;
    }
    if start < pieces.len() {
        out.push(start..pieces.len());
    }
    out
}

/// 常见语言标识的显示名称；不认识的原样返回标识。
pub fn language_name(code: &str) -> String {
    let primary = code
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let name = match primary.as_str() {
        "ar" => tr("阿拉伯语", "Arabic"),
        "de" => tr("德语", "German"),
        "en" => tr("英语", "English"),
        "es" => tr("西班牙语", "Spanish"),
        "fr" => tr("法语", "French"),
        "hi" => tr("印地语", "Hindi"),
        "id" => tr("印尼语", "Indonesian"),
        "it" => tr("意大利语", "Italian"),
        "ja" => tr("日语", "Japanese"),
        "ko" => tr("韩语", "Korean"),
        "nl" => tr("荷兰语", "Dutch"),
        "pl" => tr("波兰语", "Polish"),
        "pt" => tr("葡萄牙语", "Portuguese"),
        "ru" => tr("俄语", "Russian"),
        "sv" => tr("瑞典语", "Swedish"),
        "th" => tr("泰语", "Thai"),
        "tr" => tr("土耳其语", "Turkish"),
        "uk" => tr("乌克兰语", "Ukrainian"),
        "vi" => tr("越南语", "Vietnamese"),
        "zh" => tr("中文", "Chinese"),
        _ => return code.trim().to_owned(),
    };
    name.to_owned()
}

/// 一封邮件的翻译进度。
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Working { done: usize, total: usize },
    Done,
    Failed(String),
}

/// 一封邮件的译文。放在全局，切换邮件或对话后回来仍在，翻译也不因界面重建而中断。
#[derive(Debug, Clone, PartialEq)]
pub struct Translated {
    /// 译成的界面语言；界面换了语言后这份译文不再显示。
    pub lang: Lang,
    /// 已放回译文的正文 HTML（清洗后），还没译好的段落是原文。
    pub html: String,
    pub status: Status,
    /// 原文的主要语言（BCP 47），模型没有给出时为空。
    pub source_language: String,
    /// 正在显示译文；点“显示原文”后为假，再点“显示译文”不必重新翻译。
    pub shown: bool,
    job: u64,
}

static TRANSLATIONS: GlobalSignal<HashMap<MessageKey, Translated>> = Signal::global(HashMap::new);
static JOBS: GlobalSignal<u64> = Signal::global(|| 0);

/// 这封邮件当前界面语言的译文（订阅变化）。
pub fn get(key: &MessageKey) -> Option<Translated> {
    let lang = crate::lang::current();
    TRANSLATIONS
        .read()
        .get(key)
        .filter(|t| t.lang == lang)
        .cloned()
}

/// 在译文和原文之间切换。
pub fn set_shown(key: &MessageKey, shown: bool) {
    if let Some(t) = TRANSLATIONS.write().get_mut(key) {
        t.shown = shown;
    }
}

enum Progress {
    Batch {
        range: std::ops::Range<usize>,
        result: ai::Translation,
    },
    Failed(String),
}

/// 开始把一封邮件译成界面语言：在后台线程中逐批请求，每译好一批就更新显示。
pub fn start(key: MessageKey, email_html: &str, settings: AiSettings) {
    let sanitized = crate::mail_html::sanitize_email(email_html);
    let doc = Document::parse(&sanitized);
    let pieces = doc.pieces();
    let ranges = batches(&pieces, BATCH_CHARS);
    let total = ranges.len();
    let job = {
        let mut jobs = JOBS.write();
        *jobs += 1;
        *jobs
    };
    TRANSLATIONS.write().insert(
        key.clone(),
        Translated {
            lang: crate::lang::current(),
            html: sanitized,
            status: if total == 0 {
                Status::Done
            } else {
                Status::Working { done: 0, total }
            },
            source_language: String::new(),
            shown: true,
            job,
        },
    );
    if total == 0 {
        return;
    }

    let (tx, mut rx) = futures_channel::mpsc::unbounded::<Progress>();
    std::thread::spawn(move || {
        let assistant = match settings.assistant() {
            Ok(a) => a,
            Err(e) => {
                let _ = tx.unbounded_send(Progress::Failed(e.to_string()));
                return;
            }
        };
        for range in ranges {
            let msg = match assistant.translate(&pieces[range.clone()]) {
                Ok(result) => Progress::Batch { range, result },
                Err(e) => Progress::Failed(e.to_string()),
            };
            let failed = matches!(msg, Progress::Failed(_));
            if tx.unbounded_send(msg).is_err() || failed {
                return;
            }
        }
    });

    // 不随某个界面组件结束：切换邮件后翻译照常完成。
    dioxus::core::spawn_forever(async move {
        let mut results: Vec<Option<String>> = vec![None; doc.pieces().len()];
        let mut done = 0;
        let update = |f: &mut dyn FnMut(&mut Translated)| {
            if let Some(t) = TRANSLATIONS.write().get_mut(&key).filter(|t| t.job == job) {
                f(t);
            }
        };
        while let Some(msg) = rx.next().await {
            match msg {
                Progress::Batch { range, result } => {
                    for (slot, text) in results[range].iter_mut().zip(result.segments) {
                        *slot = Some(text);
                    }
                    done += 1;
                    let html = doc.render(&results);
                    update(&mut |t| {
                        t.html = html.clone();
                        if t.source_language.is_empty() {
                            t.source_language = result.language.clone();
                        }
                        t.status = if done == total {
                            Status::Done
                        } else {
                            Status::Working { done, total }
                        };
                    });
                }
                Progress::Failed(e) => {
                    update(&mut |t| t.status = Status::Failed(e.clone()));
                    return;
                }
            }
        }
        if done < total {
            update(&mut |t| {
                t.status = Status::Failed(
                    tr(
                        "后台任务意外结束",
                        "The background task stopped unexpectedly",
                    )
                    .into(),
                )
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail_html::sanitize_email;

    fn upper(doc: &Document) -> String {
        let t: Vec<Option<String>> = doc
            .pieces()
            .iter()
            .map(|p| {
                // 只改文字，不动标记。
                let items = markers(p);
                let mut s = String::new();
                for item in items {
                    match item {
                        Item::Text(t) => s.push_str(&t.to_uppercase()),
                        Item::Marker(id, Kind::Open) => s.push_str(&format!("<{id}>")),
                        Item::Marker(id, Kind::Close) => s.push_str(&format!("</{id}>")),
                        Item::Marker(id, Kind::Void) => s.push_str(&format!("<{id}/>")),
                    }
                }
                Some(s)
            })
            .collect();
        doc.render(&t)
    }

    #[test]
    fn untranslated_render_is_identical() {
        let html = sanitize_email(
            "<html><head><style>p{color:red}</style></head><body><table><tr><td style=\"padding:4px\">Hello <b>world</b> &amp; you</td><td>12:30</td></tr></table>\
             <p>Line one<br>line two</p><!-- note --><pre>  keep\n  spaces </pre></body></html>",
        );
        let doc = Document::parse(&html);
        assert_eq!(doc.render(&[]), html);
        assert_eq!(doc.render(&vec![None; doc.pieces().len()]), html);
    }

    #[test]
    fn pieces_follow_blocks_and_mark_inline_tags() {
        let html = sanitize_email(
            "<style>.x{}</style><div><p>Hi <b>Lin</b>,</p><p>Please <a href=\"https://example.com/a?x=1&amp;y=2\">confirm</a> by <i>Friday</i>.</p>\
             <table><tr><td>Total</td><td>$12.00</td></tr></table></div>",
        );
        let doc = Document::parse(&html);
        assert_eq!(
            doc.pieces(),
            vec![
                "Hi <1>Lin</1>,",
                "Please <1>confirm</1> by <2>Friday</2>.",
                "Total"
            ]
        );
        let out = upper(&doc);
        assert!(out.contains("<p>HI <b>LIN</b>,</p>"), "{out}");
        assert!(
            out.contains("PLEASE <a href=\"https://example.com/a?x=1&amp;y=2\" rel=\"noopener noreferrer\">CONFIRM</a> BY <i>FRIDAY</i>."),
            "{out}"
        );
        assert!(out.contains("<td>$12.00</td>"), "{out}");
        assert!(out.contains("<style>.x{}</style>"), "{out}");
    }

    #[test]
    fn plain_text_mail_splits_at_blank_lines_and_keeps_line_breaks() {
        let html = "<html><body>Hi Lin,<br/><br/>Would Thursday work?<br/>Also, a 10% discount?<br/><br/>Thanks,<br/>Maya<br/></body></html>";
        let doc = Document::parse(&sanitize_email(html));
        assert_eq!(
            doc.pieces(),
            vec![
                "Hi Lin,",
                "Would Thursday work?<1/>Also, a 10% discount?",
                "Thanks,<1/>Maya"
            ]
        );
        let out = upper(&doc);
        assert!(out.contains("HI LIN,<br><br>WOULD THURSDAY WORK?<br>ALSO, A 10% DISCOUNT?<br><br>THANKS,<br>MAYA<br>"), "{out}");
    }

    #[test]
    fn entities_are_decoded_for_the_model_and_escaped_again() {
        let doc = Document::parse(&sanitize_email("<p>Fish &amp; chips &lt;3 &nbsp;today</p>"));
        assert_eq!(doc.pieces(), vec!["Fish & chips <3 today"]);
        let out = doc.render(&[Some("鱼 & 薯条 <3 <script>".into())]);
        assert_eq!(out, "<p>鱼 &amp; 薯条 &lt;3 &lt;script&gt;</p>");
    }

    #[test]
    fn markers_can_move_but_broken_markers_drop_inline_formatting() {
        let doc = Document::parse(&sanitize_email("<p>Meet <b>Thursday</b> at <i>3</i></p>"));
        assert_eq!(doc.pieces(), vec!["Meet <1>Thursday</1> at <2>3</2>"]);
        // 语序变化：标记跟着词走。
        assert_eq!(
            doc.render(&[Some("<1>周四</1><2>3</2>点见".into())]),
            "<p><b>周四</b><i>3</i>点见</p>"
        );
        // 少了一个标记：去掉段内格式，文字仍然换成译文。
        assert_eq!(
            doc.render(&[Some("<1>周四</1>3点见".into())]),
            "<p>周四3点见</p>"
        );
        // 不存在的编号、结束在开始之前：同样处理。
        assert_eq!(
            doc.render(&[Some("</1>周四<1><2>3</2><9>".into())]),
            "<p>周四3</p>"
        );
    }

    #[test]
    fn tags_spanning_blocks_stay_balanced() {
        // <font> 开始于一段、结束于另一段，中间隔着块级标签。
        let html = "<font color=\"red\">Hello <div>inner text</div> bye</font>";
        let doc = Document::parse(html);
        assert_eq!(doc.pieces(), vec!["Hello", "inner text", "bye"]);
        let out = upper(&doc);
        assert_eq!(
            out,
            "<font color=\"red\">HELLO <div>INNER TEXT</div> BYE</font>"
        );
        // 标记弄乱时仍保留跨段标签。
        let html = "<p>One <b>two<div>three</div>four</b> five</p>";
        let doc = Document::parse(html);
        assert_eq!(doc.pieces(), vec!["One <1>two", "three", "four</1> five"]);
        assert_eq!(
            doc.render(&[Some("一 二".into()), None, Some("四 五".into())]),
            "<p>一 二<b><div>three</div></b>四 五</p>"
        );
    }

    #[test]
    fn numbers_and_symbols_alone_are_not_sent() {
        let doc = Document::parse("<td>12:30</td><td> | </td><td>&nbsp;</td><p>OK</p>");
        assert_eq!(doc.pieces(), vec!["OK"]);
    }

    #[test]
    fn pre_keeps_whitespace() {
        let doc = Document::parse("<pre>a  b\n  c</pre><p>x \n  y</p>");
        assert_eq!(doc.pieces(), vec!["a  b\n  c", "x y"]);
    }

    #[test]
    fn quoted_attributes_with_angle_brackets_are_one_tag() {
        let doc = Document::parse(
            "<p><img alt=\"a > b\" src=\"cid:x\">Caption <span title='x>y'>here</span></p>",
        );
        assert_eq!(doc.pieces(), vec!["Caption <1>here</1>"]);
    }

    #[test]
    fn long_paragraphs_are_split_at_line_breaks() {
        let line = "word ".repeat(200);
        let html = format!("<p>{line}<br>{line}<br>{line}</p>");
        let doc = Document::parse(&html);
        assert_eq!(doc.pieces().len(), 2);
        assert_eq!(doc.render(&[]), html);
    }

    #[test]
    fn language_names() {
        crate::lang::init(Lang::En);
        assert_eq!(language_name("fr"), "French");
        assert_eq!(language_name("zh-Hant"), "Chinese");
        assert_eq!(language_name(" tlh "), "tlh");
    }

    #[test]
    fn batches_respect_the_size_limit() {
        let p = |n: usize| "x".repeat(n);
        let pieces = vec![p(10), p(10), p(30), p(5), p(50), p(1)];
        assert_eq!(batches(&pieces, 25), vec![0..2, 2..3, 3..4, 4..5, 5..6]);
        assert_eq!(batches(&pieces, 1000), vec![0..6]);
        assert!(batches(&[], 10).is_empty());
    }
}
