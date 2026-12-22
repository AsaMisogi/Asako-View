//! 试读与排版是两个独立的消费者。这里只从容器中取开头，绝不解包到磁盘、
//! 加载外部资源、执行脚本或把这份不完整的正文当作可保存的文档。
use super::kindle;
use anyhow::{Context, Result, ensure};
use quick_xml::{Reader, events::Event};
use roxmltree::Document;
use std::{collections::HashMap, fs::File, io::Read, path::Path};
use zip::ZipArchive;

const TEXT_BYTES: usize = 16 * 1024;
const PARAGRAPHS: usize = 128;

#[derive(Default)]
struct Article {
    lines: Vec<String>,
    bytes: usize,
    pending: String,
}
impl Article {
    fn full(&self) -> bool {
        self.bytes >= TEXT_BYTES || self.lines.len() >= PARAGRAPHS
    }

    fn flush(&mut self) {
        if !self.full() && !self.pending.trim().is_empty() {
            let text = self.pending.trim();
            let end = text.floor_char_boundary((TEXT_BYTES - self.bytes).min(text.len()));
            self.lines.push(text[..end].into());
            self.bytes += end;
        }
        self.pending.clear();
    }

    /// 不构建章节 DOM。PalmDOC 老书不是严格 XHTML，KF8 也可能把段落片段放到
    /// 空的 body 骨架之后；只取块级标签内的文字，避免把后面的 CSS 当正文。
    fn append(&mut self, xml: &str) {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().check_end_names = false;
        reader.config_mut().allow_unmatched_ends = true;
        let mut skip = None;
        let mut blocks = 0usize;
        while !self.full() && self.pending.len() < TEXT_BYTES {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let name = e.local_name().as_ref().to_ascii_lowercase();
                    if skip.is_some() {
                        continue;
                    }
                    if matches!(
                        name.as_slice(),
                        b"head" | b"nav" | b"script" | b"style" | b"description" | b"binary"
                    ) {
                        skip = Some(name);
                    } else if block(&name) {
                        self.flush();
                        blocks += 1;
                    } else if name == b"br" {
                        self.flush();
                    }
                }
                Ok(Event::End(e)) => {
                    let name = e.local_name().as_ref().to_ascii_lowercase();
                    if skip.as_ref() == Some(&name) {
                        skip = None;
                    } else if skip.is_none() && block(&name) {
                        self.flush();
                        blocks = blocks.saturating_sub(1);
                    }
                }
                Ok(Event::Empty(e)) if e.local_name().as_ref().eq_ignore_ascii_case(b"br") => {
                    self.flush()
                }
                Err(_) | Ok(Event::Eof) => break,
                _ if blocks == 0 || skip.is_some() => {}
                Ok(Event::Text(t)) => self.pending.push_str(&String::from_utf8_lossy(&t)),
                Ok(Event::CData(t)) => self.pending.push_str(&String::from_utf8_lossy(&t)),
                Ok(Event::GeneralRef(r)) => {
                    if let Ok(Some(c)) = r.resolve_char_ref() {
                        self.pending.push(c);
                    } else if let Ok(name) = r.decode() {
                        self.pending
                            .push_str(quick_xml::escape::resolve_xml_entity(&name).unwrap_or(" "));
                    }
                }
                _ => {}
            }
        }
        self.flush();
    }
}

fn block(name: &[u8]) -> bool {
    matches!(
        name,
        b"p" | b"div"
            | b"h1"
            | b"h2"
            | b"h3"
            | b"h4"
            | b"h5"
            | b"h6"
            | b"blockquote"
            | b"subtitle"
            | b"v"
    )
}

fn prefix(input: impl Read, limit: u64) -> Result<String> {
    let mut bytes = Vec::new();
    input.take(limit).read_to_end(&mut bytes)?;
    // UTF-16 BOM 及常见的俄文 FB2。仅对 XML 声明取编码，不能让正文中的
    // “encoding” 文本或一张图片里的数据改变整篇的解码方式。
    let encoding = encoding_rs::Encoding::for_bom(&bytes)
        .map(|t| t.0)
        .or_else(|| {
            let decl = std::str::from_utf8(bytes.split(|&b| b == b'>').next()?).ok()?;
            let label = decl
                .strip_prefix("<?xml")?
                .split_once("encoding")?
                .1
                .split(['"', '\''])
                .nth(1)?;
            encoding_rs::Encoding::for_label(label.as_bytes())
        })
        .unwrap_or(encoding_rs::UTF_8);
    Ok(encoding.decode(&bytes).0.into_owned())
}

/// href 相对 OPF，使用 ZIP 内部的 / 路径，而不是系统路径。仅按名字读归档，
/// 既不下载外链，也不允许 ../ 回到容器外。
fn entry(opf: &str, href: &str) -> Option<String> {
    let bare = href.split(['?', '#']).next()?;
    let href = percent_encoding::percent_decode_str(bare)
        .decode_utf8()
        .ok()?;
    let mut parts = opf.split('/').collect::<Vec<_>>();
    parts.pop();
    for part in href.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn epub(file: File, out: &mut Article) -> Result<()> {
    let mut zip = ZipArchive::new(file)?;
    if zip.index_for_name_raw(b"META-INF/rights.xml").is_some() {
        anyhow::bail!("授权信息交给排版器");
    }
    let container = prefix(zip.by_name("META-INF/container.xml")?, 64 << 10)?;
    let doc = Document::parse(&container)?;
    let opf = doc
        .descendants()
        .find(|n| n.tag_name().name() == "rootfile")
        .and_then(|n| n.attribute("full-path"))
        .context("EPUB 缺少包描述")?;
    let package = prefix(zip.by_name(opf)?, 2 << 20)?;
    let doc = Document::parse(&package)?;
    let items = doc
        .descendants()
        .filter(|n| {
            n.tag_name().name() == "item"
                && matches!(
                    n.attribute("media-type"),
                    Some("application/xhtml+xml" | "text/html")
                )
        })
        .filter_map(|n| Some((n.attribute("id")?, n.attribute("href")?)))
        .collect::<HashMap<_, _>>();
    // 依阅读顺序而非 ZIP 存储序。前几个条目可能只是封面、目录或扉页，继续
    // 找真正的开篇；每项有独立读取上限，避免首章就是几百 MB 的合并 HTML。
    for item in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "itemref" && n.attribute("linear") != Some("no"))
        .take(8)
    {
        let Some(name) = item
            .attribute("idref")
            .and_then(|id| items.get(id))
            .and_then(|href| entry(opf, href))
        else {
            continue;
        };
        if let Ok(chapter) = zip.by_name(&name) {
            out.append(&prefix(chapter, 128 << 10)?);
        }
        if out.full() {
            break;
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Vec<String>> {
    let mut out = Article::default();
    let file = File::open(path)?;
    let kind = path.extension().unwrap_or_default().to_ascii_lowercase();
    if kind == "epub" || kind == "kepub" {
        epub(file, &mut out)?;
    } else if kind == "fb2" {
        out.append(&prefix(file, 256 << 10)?);
    } else if matches!(
        kind.to_str(),
        Some("mobi" | "azw" | "azw3" | "pobi" | "prc")
    ) {
        out.append(&kindle::read(file)?);
    }
    ensure!(!out.lines.is_empty(), "未找到可预览的正文");
    Ok(out.lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xml_ref_text_and_empty_kf8_skeleton() {
        let mut a = Article::default();
        a.append("<description><p>摘要</p></description><body></body><nav><h1>目录</h1></nav>\
            <p> 玉兰 <b>&amp;</b> &#x6885;</p><style>p {color:red}</style><p>第二行<br/>第三行</p>.css { }");
        assert_eq!(a.lines, ["玉兰 & 梅", "第二行", "第三行"]);
        assert_eq!(
            entry("OEBPS/spine/book.opf", "../A%20B.xhtml#x").unwrap(),
            "OEBPS/A B.xhtml"
        );
        assert!(entry("book.opf", "../outside.xhtml").is_none());
    }
    #[test]
    fn short_utf8_excerpt_stops_in_long_paragraph() {
        let mut a = Article::default();
        a.append(&format!("<p>{}</p>", "玉兰".repeat(9999)));
        assert!(a.lines[0].len() <= TEXT_BYTES);
        assert!(a.lines[0].ends_with('玉'));
    }
}
