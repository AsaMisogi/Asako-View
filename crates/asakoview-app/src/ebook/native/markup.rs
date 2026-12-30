//! 流式处理宽松 HTML / XHTML 和 FictionBook 共用的排版元素。
//! 原文始终按普通文字转义；只有转换器本身可以生成 Markdown 图片、标题和代码。
use anyhow::Result;
use quick_xml::{
    Reader,
    escape::resolve_html5_entity,
    events::{BytesStart, Event},
};
use std::collections::HashMap;

pub(super) struct Heading {
    pub level: usize,
    pub title: String,
}
pub(super) type Targets = HashMap<String, Vec<Heading>>;

#[derive(Default)]
pub(super) struct Chapter {
    pub markdown: String,
    pub title: String,
    pub headings: bool,
}

fn literal(out: &mut String, text: &str) {
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '~' | '[' | ']' | '<' | '>' | '^' | '$' | '|' | '#' | '&' | '\u{60}'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
}

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    literal(&mut out, text);
    out
}

fn attr(e: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    let a = e
        .html_attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref().eq_ignore_ascii_case(name))?;
    Some(
        a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()?
            .into_owned(),
    )
}

#[derive(Default)]
struct Writer {
    chapter: Chapter,
    line: String,
    level: usize,
    section: usize,
    quotes: usize,
    lists: Vec<Option<usize>>,
    bullet: Option<String>,
    target: Option<Heading>,
    pre: bool,
    code: bool,
    table: Vec<Vec<String>>,
    row: Vec<String>,
    cell: bool,
}

impl Writer {
    fn anchor(&mut self, headings: Vec<Heading>) {
        self.flush();
        for next in headings {
            if let Some(prev) = self.target.replace(next) {
                self.heading(prev);
            }
        }
    }
    fn text(&mut self, s: &str) {
        if self.pre || self.code {
            self.line.push_str(s);
            return;
        }
        let mut space = s.starts_with(|c: char| c.is_ascii_whitespace());
        for word in s.split_ascii_whitespace() {
            if space && !self.line.is_empty() && !self.line.ends_with([' ', '\n']) {
                self.line.push(' ');
            }
            if self.line.is_empty()
                && (matches!(word, "-" | "+" | "---" | "===")
                    || word
                        .strip_suffix(['.', ')'])
                        .is_some_and(|n| n.parse::<u32>().is_ok()))
            {
                if word.starts_with(['-', '+', '=']) {
                    self.line.push('\\');
                } else {
                    self.line.push_str(&word[..word.len() - 1]);
                    self.line.push('\\');
                    self.line.push_str(&word[word.len() - 1..]);
                    space = true;
                    continue;
                }
            }
            literal(&mut self.line, word);
            space = true;
        }
        if s.ends_with(|c: char| c.is_ascii_whitespace())
            && !self.line.is_empty()
            && !self.line.ends_with([' ', '\n'])
        {
            self.line.push(' ');
        }
    }

    fn heading(&mut self, heading: Heading) {
        let md = &mut self.chapter.markdown;
        md.push_str(&"#".repeat(heading.level.clamp(1, 6)));
        md.push(' ');
        md.push_str(&escape(&heading.title));
        md.push_str("\n\n");
        self.chapter.headings = true;
    }

    fn flush(&mut self) {
        if self.cell || self.pre || self.line.trim().is_empty() {
            return;
        }
        if let Some(h) = self.target.take() {
            // 同一锚点常有一个空 <a> 再跟 <h1>。用目录层级取代千篇一律的 h1，
            // 标题与正文不同则保留正文，不把任意锚点后的首段误删。
            let same = self.line.trim().trim_matches('*') == escape(&h.title);
            self.heading(h);
            self.level = 0;
            if same {
                self.line.clear();
                return;
            }
        }
        let md = &mut self.chapter.markdown;
        let text = self.line.trim();
        if self.level != 0 {
            md.push_str(&"#".repeat(self.level.min(6)));
            md.push(' ');
            self.chapter.headings = true;
        }
        let bullet = self.bullet.take();
        for (i, line) in text.split('\n').enumerate() {
            for _ in 0..self.quotes.min(32) {
                md.push_str("> ");
            }
            if let Some(prefix) = &bullet {
                if i == 0 {
                    md.push_str(prefix);
                } else {
                    md.push_str(&" ".repeat(prefix.len()));
                }
            }
            md.push_str(line);
            md.push('\n');
        }
        if bullet.is_none() {
            md.push('\n');
        }
        self.line.clear();
    }

    fn end_table(&mut self) {
        let cols = self.table.iter().map(Vec::len).max().unwrap_or_default();
        let md = &mut self.chapter.markdown;
        // 稀疏宽表降级为逐行文本，保留末列正文，不按最大列数补出海量空格。
        let sparse = cols > 128 || cols.saturating_mul(self.table.len()) > 1_000_000;
        for (i, mut row) in self.table.drain(..).enumerate() {
            if sparse {
                md.push_str(&row.join(" · "));
                md.push_str("\n\n");
                continue;
            }
            row.resize(cols, String::new());
            md.push_str("| ");
            md.push_str(&row.join(" | "));
            md.push_str(" |\n");
            if i == 0 {
                md.push_str(&"| --- ".repeat(cols));
                md.push_str("|\n");
            }
        }
        md.push('\n');
    }

    fn tag(&mut self, tag: &[u8], start: bool, fb: bool) {
        if tag == b"pre" {
            if start {
                self.flush();
                self.pre = true;
            } else {
                self.pre = false;
                let n = self
                    .line
                    .split(|c| c != '\u{60}')
                    .map(str::len)
                    .max()
                    .unwrap_or(0);
                let fence = "\u{60}".repeat(3.max(n + 1));
                self.chapter.markdown.push_str(&format!(
                    "{fence}\n{}\n{fence}\n\n",
                    self.line.trim_matches('\n')
                ));
                self.line.clear();
            }
            return;
        }
        if self.pre {
            return;
        }
        match tag {
            b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" | b"title" | b"subtitle" => {
                self.flush();
                self.level = if !start {
                    0
                } else if tag[0] == b'h' {
                    (tag[1] - b'0') as usize
                } else {
                    self.section.max(1) + usize::from(tag == b"subtitle")
                };
            }
            b"section" => {
                self.flush();
                self.section = if start {
                    self.section + 1
                } else {
                    self.section.saturating_sub(1)
                };
            }
            b"p" if fb && self.level > 0 => {
                if start && !self.line.is_empty() {
                    self.line.push(' ');
                }
            }
            b"p" | b"div" | b"article" | b"body" | b"figure" | b"figcaption" | b"header"
            | b"footer" | b"stanza" | b"poem" | b"text-author" | b"pagebreak" | b"center"
            | b"dt" | b"dd" => self.flush(),
            b"br" | b"v" if start && !self.line.is_empty() => self.line.push_str("  \n"),
            b"empty-line" if start => {
                self.flush();
                self.chapter.markdown.push_str("\u{a0}\n\n");
            }
            b"hr" if start => {
                self.flush();
                self.chapter.markdown.push_str("***\n\n");
            }
            b"b" | b"strong" => self.line.push_str("**"),
            b"i" | b"emphasis" | b"em" => self.line.push('*'),
            b"s" | b"strike" | b"strikethrough" | b"del" => self.line.push_str("~~"),
            b"code" | b"tt" => {
                self.code = start;
                self.line.push('\u{60}');
            }
            b"blockquote" | b"cite" | b"epigraph" => {
                self.flush();
                self.quotes = if start {
                    self.quotes + 1
                } else {
                    self.quotes.saturating_sub(1)
                };
            }
            b"ol" | b"ul" => {
                self.flush();
                if start {
                    self.lists.push((tag == b"ol").then_some(1));
                } else {
                    self.lists.pop();
                    if self.lists.is_empty() {
                        self.chapter.markdown.push('\n');
                    }
                }
            }
            b"li" => {
                self.flush();
                self.bullet = start.then(|| {
                    let indent = "    ".repeat(self.lists.len().saturating_sub(1).min(32));
                    if let Some(Some(n)) = self.lists.last_mut() {
                        let prefix = format!("{indent}{n}. ");
                        *n += 1;
                        prefix
                    } else {
                        format!("{indent}- ")
                    }
                });
            }
            b"table" => {
                self.flush();
                if !start {
                    self.end_table();
                }
            }
            b"tr" if !start => self.table.push(std::mem::take(&mut self.row)),
            b"td" | b"th" => {
                self.cell = start;
                if !start {
                    self.row.push(self.line.trim().replace('\n', " "));
                    self.line.clear();
                }
            }
            _ => {}
        }
    }
}

pub(super) fn render(
    source: &str,
    mut targets: Targets,
    fb: bool,
    mut image: impl FnMut(&str) -> Option<String>,
) -> Result<Chapter> {
    let mut w = Writer::default();
    if let Some(headings) = targets.remove("") {
        w.anchor(headings);
    }
    let mut r = Reader::from_str(source);
    r.config_mut().check_end_names = false;
    r.config_mut().allow_unmatched_ends = true;
    r.config_mut().allow_dangling_amp = true;
    let mut skip = None;
    let mut head = false;
    let mut title = false;
    loop {
        anyhow::ensure!(w.chapter.markdown.len() <= super::BOOK, super::size_error());
        let event = r.read_event()?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if skip.is_some() {
                    continue;
                }
                let name = e.local_name();
                let mut lower;
                let tag = if name.as_ref().iter().any(u8::is_ascii_uppercase) {
                    lower = name.as_ref().to_vec();
                    lower.make_ascii_lowercase();
                    &lower[..]
                } else {
                    name.as_ref()
                };
                if matches!(tag, b"script" | b"style" | b"binary" | b"noscript") && !empty {
                    skip = Some(tag.to_vec());
                    continue;
                }
                if tag == b"head" {
                    head = !empty;
                }
                if tag == b"body" {
                    head = false;
                    title = false;
                }
                if head {
                    if tag == b"title" {
                        title = !empty;
                    }
                    continue;
                }
                if !targets.is_empty()
                    && let Some(h) = attr(&e, b"id")
                        .or_else(|| attr(&e, b"name"))
                        .and_then(|id| targets.remove(&id))
                {
                    w.anchor(h);
                }
                if matches!(tag, b"image" | b"img") {
                    let src = attr(&e, b"recindex")
                        .or_else(|| attr(&e, b"src"))
                        .or_else(|| attr(&e, b"href"));
                    let alt = attr(&e, b"alt").unwrap_or_default();
                    if let Some(url) = src.as_deref().and_then(&mut image) {
                        w.line.push_str(&format!("![{}](<{url}>)", escape(&alt)));
                    } else {
                        w.text(&alt);
                    }
                } else {
                    w.tag(tag, true, fb);
                    if empty {
                        w.tag(tag, false, fb);
                    }
                }
            }
            Event::End(e) => {
                let name = e.local_name();
                let tag = name.as_ref();
                if let Some(s) = &skip {
                    if tag.eq_ignore_ascii_case(s) {
                        skip = None;
                    }
                } else if head {
                    if tag.eq_ignore_ascii_case(b"head") {
                        head = false;
                    }
                    if tag.eq_ignore_ascii_case(b"title") {
                        title = false;
                    }
                } else if tag.iter().any(u8::is_ascii_uppercase) {
                    w.tag(&tag.to_ascii_lowercase(), false, fb);
                } else {
                    w.tag(tag, false, fb);
                }
            }
            Event::Eof => break,
            _ if skip.is_some() || head && !title => {}
            _ => {
                let mut buf = [0; 4];
                let text = match &event {
                    Event::Text(t) => std::str::from_utf8(t)?,
                    Event::CData(t) => std::str::from_utf8(t)?,
                    Event::GeneralRef(e) => {
                        if let Some(c) = e.resolve_char_ref()? {
                            c.encode_utf8(&mut buf)
                        } else {
                            resolve_html5_entity(std::str::from_utf8(e)?).unwrap_or("\u{fffd}")
                        }
                    }
                    _ => continue,
                };
                if title {
                    w.chapter.title.push_str(text);
                } else {
                    w.text(text);
                }
            }
        }
    }
    if w.pre {
        w.tag(b"pre", false, fb);
    }
    w.flush();
    Ok(w.chapter)
}
