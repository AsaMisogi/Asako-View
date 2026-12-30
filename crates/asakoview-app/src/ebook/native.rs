//! 全本投影只在后台生成。按 spine 顺序一次解一章，媒体与正文分开缓存，
//! 不解开整个 ZIP，也不让书里的路径、链接或脚本成为本机文件操作。
mod markup;
#[cfg(test)]
mod tests;

use super::{fnv1a_bytes, kindle, stable_identity};
use crate::tr;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use markup::{Heading, Targets};
use roxmltree::{Document, Node};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

pub(crate) fn supports(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "epub" | "kepub" | "fb2" | "mobi" | "azw" | "azw3" | "pobi" | "prc"
    )
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

pub(crate) fn read(path: &Path, cache: &Path) -> Result<(String, PathBuf, HashSet<usize>, usize)> {
    let source = std::path::absolute(path)?;
    let key = stable_identity(&source)?;
    let media = Media(
        cache.join("native-media").join(format!("{key:016x}")),
        Cell::new(MEDIA_TOTAL),
    );
    let file = File::open(&source)?;
    let mut pages = HashSet::new();
    let (md, body_start) = match extension(path).as_str() {
        "epub" | "kepub" => epub(file, &media, &mut pages)?,
        "fb2" => fb2(file, &media)?,
        _ if supports(path) => (mobi(file, &media)?, 0),
        _ => bail!(tr("此格式需使用 Calibre 排版。")),
    };
    ensure!(!md.trim().is_empty(), tr("没有找到可阅读的正文。"));
    ensure!(
        stable_identity(&source)? == key,
        tr("读取时文件发生变化，请重新打开")
    );
    Ok((md, media.0, pages, body_start))
}

// 以实际解压字节而非压缩包长度计费，避免伪造 ZIP 元数据绕过限制。
const CHAPTER: u64 = 32 * 1024 * 1024;
const BOOK: usize = 128 * 1024 * 1024;
const MEDIA_ITEM: u64 = 64 * 1024 * 1024;
const MEDIA_TOTAL: u64 = 512 * 1024 * 1024;
fn size_error() -> &'static str {
    tr("电子书解压后过大，已停止读取。")
}
struct Media(PathBuf, Cell<u64>);
impl Media {
    /// 本地只使用程序生成的名字。临时文件原子发布，避免同时开两栏时读到半张图。
    fn save(
        &self,
        name: &str,
        ext: &str,
        extract: impl FnOnce(&mut File, u64) -> Result<()>,
    ) -> Option<String> {
        let ext = match ext {
            "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "svg" | "avif" | "tiff" => ext,
            "svg+xml" => "svg",
            _ => "img",
        };
        let key = fnv1a_bytes(0xcbf29ce484222325, name.as_bytes());
        let leaf = format!("{key:016x}.{ext}");
        let path = self.0.join(&leaf);
        if !path.is_file() {
            fs::create_dir_all(&self.0).ok()?;
            let mut stage = tempfile::NamedTempFile::new_in(&self.0).ok()?;
            let limit = self.1.get().min(MEDIA_ITEM);
            if limit == 0 {
                return None;
            }
            let result = extract(stage.as_file_mut(), limit);
            let bytes = stage.as_file().metadata().ok()?.len();
            self.1.set(self.1.get().saturating_sub(bytes));
            if result.is_err()
                || bytes > limit
                || bytes == 0
                || stage.persist_noclobber(&path).is_err() && !path.is_file()
            {
                return None;
            }
        }
        Some(leaf)
    }

    fn binary(&self, name: &str, mime: &str, data: &str) -> Option<String> {
        self.save(
            name,
            mime.strip_prefix("image/").unwrap_or(""),
            |dest, limit| {
                ensure!(data.len() as u64 <= limit.saturating_mul(2), size_error());
                let bytes: Vec<_> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
                let decoded = BASE64_STANDARD.decode(bytes)?;
                ensure!(decoded.len() as u64 <= limit, size_error());
                dest.write_all(&decoded)?;
                Ok(())
            },
        )
    }

    fn archived(&self, zip: &mut ZipArchive<File>, path: &str) -> Option<String> {
        if let Some((mime, data)) = path
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
        {
            return self.binary(path, mime, data);
        }
        self.save(path, &extension(Path::new(path)), |dest, limit| {
            io::copy(&mut zip.by_name(path)?.take(limit + 1), dest)?;
            Ok(())
        })
    }
}

fn decode(input: impl Read) -> Result<String> {
    decode_limit(input, CHAPTER)
}
fn decode_limit(input: impl Read, limit: u64) -> Result<String> {
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, size_error());
    let encoding = encoding_rs::Encoding::for_bom(&bytes)
        .map(|b| b.0)
        .or_else(|| {
            let head =
                String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
            let decl = head
                .trim_start()
                .strip_prefix("<?xml")
                .and_then(|d| d.split('>').next()?.split_once("encoding").map(|p| p.1))
                .or_else(|| {
                    head.split_once("<meta")?
                        .1
                        .split_once("charset")
                        .map(|p| p.1)
                })?;
            let label = decl
                .trim_start()
                .strip_prefix('=')?
                .trim_start_matches([' ', '"', '\''])
                .split(['"', '\'', ' ', '>', ';', '/'])
                .next()?;
            encoding_rs::Encoding::for_label(label.as_bytes())
        })
        .unwrap_or(encoding_rs::UTF_8);
    if encoding == encoding_rs::UTF_8 && !bytes.starts_with(b"\xef\xbb\xbf") {
        return Ok(String::from_utf8(bytes)
            .unwrap_or_else(|e| encoding_rs::GB18030.decode(e.as_bytes()).0.into_owned()));
    }
    Ok(encoding.decode(&bytes).0.into_owned())
}

fn xml(source: &str) -> Result<Document<'_>> {
    Ok(Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            // EPUB 2 的 NCX 经常包含外部 DOCTYPE；不提供外部实体加载器。
            allow_dtd: true,
            ..Default::default()
        },
    )?)
}

fn label(node: Node<'_, '_>) -> String {
    let text: String = node
        .descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn title_page(title: &str, authors: &[String], cover: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(image) = cover {
        out.push_str(&format!("![](<{image}>)\n\n"));
    }
    if !title.is_empty() {
        out.push_str(&format!("**{}**\n\n", markup::escape(title)));
    }
    if !authors.is_empty() {
        out.push_str(&markup::escape(&authors.join(" · ")));
        out.push_str("\n\n");
    }
    out
}

/// 路径先拆锚点再解码。只在 ZIP 名字空间中折叠 ..，外链和越界路径都不访问。
fn entry(base: &str, href: &str) -> Option<String> {
    let href = percent_encoding::percent_decode_str(href.split(['?', '#']).next()?)
        .decode_utf8()
        .ok()?;
    if href.contains([':', '\\', '\0']) || href.starts_with("//") {
        return None;
    }
    if href.is_empty() {
        return Some(base.to_owned());
    }
    let mut parts = if href.starts_with('/') {
        vec![]
    } else {
        base.rsplit_once('/')
            .map_or_else(Vec::new, |(dir, _)| dir.split('/').collect())
    };
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

type Contents = HashMap<String, Targets>;

fn contents(base: &str, text: &str, nav: bool, toc: &mut Contents) -> Result<()> {
    let normalized;
    let doc = match xml(text) {
        Ok(doc) => doc,
        Err(_) => {
            // 有些 EPUB 3 目录使用 HTML 实体而不是 XML 的五个预定义实体。
            normalized = html_entities(text);
            xml(&normalized)?
        }
    };
    let root = if nav {
        doc.descendants().find(|n| {
            n.has_tag_name("nav")
                && n.attributes().any(|a| {
                    a.name() == "type" && a.value().split_whitespace().any(|p| p == "toc")
                        || a.name() == "role" && a.value() == "doc-toc"
                })
        })
    } else {
        doc.descendants().find(|n| n.has_tag_name("navMap"))
    }
    .context("toc")?;
    let item = if nav { "li" } else { "navPoint" };
    for node in root.descendants().filter(|n| n.has_tag_name(item)) {
        let (Some(title), Some(href)) = (if nav {
            // 纯分组标题没有自己的链接，定位到组内第一节，不丢掉这一层。
            let title = node
                .children()
                .find(|n| n.has_tag_name("a") || n.has_tag_name("span"));
            (
                title,
                node.descendants()
                    .find(|n| n.has_tag_name("a"))
                    .and_then(|n| n.attribute("href")),
            )
        } else {
            (
                node.children().find(|n| n.has_tag_name("navLabel")),
                node.children()
                    .find(|n| n.has_tag_name("content"))
                    .and_then(|n| n.attribute("src")),
            )
        }) else {
            continue;
        };
        let Some(path) = entry(base, href) else {
            continue;
        };
        let title = label(title);
        if title.is_empty() {
            continue;
        }
        let id = href.split_once('#').map_or(String::new(), |(_, id)| {
            percent_encoding::percent_decode_str(id)
                .decode_utf8_lossy()
                .into_owned()
        });
        let level = node
            .ancestors()
            .take(64)
            .filter(|n| n.has_tag_name(item))
            .take(6)
            .count()
            .min(6);
        let headings = toc.entry(path).or_default().entry(id).or_default();
        if headings
            .last()
            .is_none_or(|prev| prev.level < level && prev.title != title)
        {
            headings.push(Heading { level, title });
        }
    }
    Ok(())
}

fn html_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chunks = text.split('&');
    out.push_str(chunks.next().unwrap_or_default());
    for chunk in chunks {
        if let Some((name, tail)) = chunk.split_once(';')
            && quick_xml::escape::resolve_xml_entity(name).is_none()
            && let Some(value) = quick_xml::escape::resolve_html5_entity(name)
        {
            out.push_str(&quick_xml::escape::escape(value));
            out.push_str(tail);
        } else {
            out.push('&');
            out.push_str(chunk);
        }
    }
    out
}

fn epub(file: File, media: &Media, pages: &mut HashSet<usize>) -> Result<(String, usize)> {
    let mut zip = ZipArchive::new(file)?;
    let container = decode(zip.by_name("META-INF/container.xml")?)?;
    let doc = xml(&container)?;
    let opf = doc
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .context(tr("EPUB 缺少包描述"))?;
    let package = decode(zip.by_name(opf)?)?;
    let doc = xml(&package)?;
    let title = doc
        .descendants()
        .find(|n| n.has_tag_name("title"))
        .map(label)
        .unwrap_or_default();
    let authors = doc
        .descendants()
        .filter(|n| n.has_tag_name("creator"))
        .map(label)
        .collect::<Vec<_>>();
    let cover_id = doc
        .descendants()
        .find(|n| n.has_tag_name("meta") && n.attribute("name") == Some("cover"))
        .and_then(|n| n.attribute("content"));
    let spine = doc
        .descendants()
        .find(|n| n.has_tag_name("spine"))
        .context(tr("EPUB 缺少阅读顺序"))?;
    let mut items = HashMap::new();
    let (mut nav, mut ncx, mut cover) = (None, None, None);
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let (Some(id), Some(href)) = (item.attribute("id"), item.attribute("href")) else {
            continue;
        };
        let Some(name) = entry(opf, href) else {
            continue;
        };
        let mime = item.attribute("media-type").unwrap_or("");
        let property = |key| {
            item.attribute("properties")
                .unwrap_or("")
                .split_whitespace()
                .any(|p| p == key)
        };
        if property("nav") {
            nav = Some(name.clone());
        }
        if Some(id) == spine.attribute("toc") || mime == "application/x-dtbncx+xml" {
            ncx = Some(name.clone());
        }
        if property("cover-image") || Some(id) == cover_id {
            cover = Some(name.clone());
        }
        items.insert(id, (name, mime));
    }
    let chapters = spine
        .children()
        .filter(|n| n.has_tag_name("itemref"))
        .map(|n| {
            n.attribute("idref")
                .and_then(|id| items.get(id))
                .context(tr("EPUB 缺少章节文件"))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Ok(file) = zip.by_name("META-INF/encryption.xml") {
        let data = decode(file)?;
        let encrypted = xml(&data)?;
        let names: HashSet<_> = chapters.iter().map(|(p, _)| p.as_str()).collect();
        for name in encrypted
            .descendants()
            .filter(|n| n.has_tag_name("CipherReference"))
            .filter_map(|n| entry("", n.attribute("URI")?))
        {
            if names.contains(name.as_str()) {
                bail!(tr("正文受 DRM 保护，请用授权阅读器打开。"));
            }
        }
    }
    let mut toc = Contents::new();
    for (name, is_nav) in [(nav, true), (ncx, false)] {
        if let Some(name) = name
            && let Ok(file) = zip.by_name(&name)
            && let Ok(text) = decode(file)
        {
            // 非法或残缺的目录不阻断正文，优先 EPUB 3，再由 NCX 和正文标题补全。
            let _ = contents(&name, &text, is_nav, &mut toc);
        }
    }
    let cover = cover.and_then(|p| media.archived(&mut zip, &p));
    let mut md = title_page(&title, &authors, cover.as_deref());
    let mut start = md.len();
    let mut cover_in_spine = false;
    let mut remaining = BOOK;
    for (i, (path, mime)) in chapters.into_iter().enumerate() {
        if mime.starts_with("image/") && *mime != "image/svg+xml" {
            if let Some(image) = media.archived(&mut zip, path) {
                cover_in_spine |= cover.as_ref() == Some(&image);
                pages.insert(md.len());
                md.push_str(&format!("![](<{image}>)\n\n"));
            }
            continue;
        }
        let source = decode(
            zip.by_name(path)
                .with_context(|| trf!("EPUB 缺少章节：{}", path))?,
        )?;
        remaining = remaining.checked_sub(source.len()).context(size_error())?;
        let targets = toc.remove(path).unwrap_or_default();
        let part = markup::render(&source, targets, false, |src| {
            let name = if src.starts_with("data:") {
                src.to_owned()
            } else {
                entry(path, src)?
            };
            let image = media.archived(&mut zip, &name)?;
            cover_in_spine |= cover.as_ref() == Some(&image);
            Some(image)
        })?;
        if !part.markdown.trim().is_empty() {
            if !part.headings {
                let chapter = if part.title.trim().is_empty() || part.title.trim() == title {
                    trf!("第 {} 章", i + 1)
                } else {
                    markup::escape(part.title.trim())
                };
                md.push_str(&format!("# {chapter}\n\n"));
            }
            ensure!(
                md.len().saturating_add(part.markdown.len()) <= BOOK,
                size_error()
            );
            // 只标记独占章页的图片位置，不按文件名标记：同一图可能还用作正文插图。
            let mut lines = part
                .markdown
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
            if let Some(line) = lines.next()
                && lines.next().is_none()
                && line.starts_with("![")
                && line.ends_with(">)")
                && line.matches("](<").count() == 1
            {
                pages.insert(md.len() + part.markdown.find(line).unwrap());
            }
            md.push_str(&part.markdown);
        }
    }
    ensure!(md.len() > start, tr("没有找到可阅读的正文。"));
    if cover_in_spine && cover.is_some() {
        let skip = md.find("\n\n").unwrap() + 2;
        md.drain(..skip);
        start -= skip;
        *pages = pages
            .drain()
            .filter_map(|at| at.checked_sub(skip))
            .collect();
    }
    Ok((md, start))
}

fn fb2(file: File, media: &Media) -> Result<(String, usize)> {
    let source = decode_limit(file, BOOK as u64)?;
    let doc = xml(&source)?;
    let root = doc.root_element();
    let info = root.descendants().find(|n| n.has_tag_name("title-info"));
    let fields = || info.into_iter().flat_map(|n| n.children());
    let title = fields()
        .find(|n| n.has_tag_name("book-title"))
        .map(label)
        .unwrap_or_default();
    let authors = fields()
        .filter(|n| n.has_tag_name("author"))
        .map(|a| {
            a.children()
                .filter(|n| {
                    matches!(
                        n.tag_name().name(),
                        "first-name" | "middle-name" | "last-name" | "nickname"
                    )
                })
                .map(label)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>();
    let binaries: HashMap<_, _> = root
        .children()
        .filter(|n| n.has_tag_name("binary"))
        .filter_map(|n| {
            Some((
                n.attribute("id")?,
                (n.attribute("content-type")?, n.text()?),
            ))
        })
        .collect();
    let image = |src: &str| {
        let id = src.strip_prefix('#')?;
        let &(mime, data) = binaries.get(id)?;
        media.binary(id, mime, data)
    };
    let cover = fields()
        .find(|n| n.has_tag_name("coverpage"))
        .and_then(|p| p.descendants().find(|n| n.has_tag_name("image")))
        .and_then(|n| n.attributes().find(|a| a.name() == "href"))
        .and_then(|a| image(a.value()));
    let mut md = title_page(&title, &authors, cover.as_deref());
    let start = md.len();
    for n in root.children().filter(|n| n.has_tag_name("body")) {
        let part = markup::render(&source[n.range()], Targets::new(), true, image)?;
        md.push_str(&part.markdown);
    }
    ensure!(md.len() > start, tr("没有找到可阅读的正文。"));
    Ok((md, start))
}

fn mobi(file: File, media: &Media) -> Result<String> {
    let (source, mut images) = kindle::full(file)?;
    if !source
        .split('<')
        .skip(1)
        .any(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.contains('>'))
    {
        let mut md = String::with_capacity(source.len());
        let outline = asakoview_text::extract_outline(&source, asakoview_text::SyntaxLang::Plain);
        let mut headings = outline.iter().peekable();
        for (line, text) in source.lines().enumerate() {
            if headings.next_if(|h| h.line == line).is_some() {
                md.push_str("# ");
            }
            if !text.trim().is_empty() {
                md.push_str(&markup::escape(text.trim()));
                md.push_str("\n\n");
            }
        }
        return Ok(md);
    }
    let part = markup::render(&source, Targets::new(), false, |src| {
        let rec = if let Some(id) = src.strip_prefix("kindle:embed:") {
            usize::from_str_radix(id.split('?').next()?, 32).ok()?
        } else {
            src.parse().ok()?
        };
        media.save(&rec.to_string(), "img", |dest, limit| {
            let mut data = images.get(rec).context("recindex")?;
            let mut header = [0; 8];
            data.read_exact(&mut header)?;
            ensure!(
                header.starts_with(b"\xff\xd8")
                    || header.starts_with(b"\x89PNG")
                    || header.starts_with(b"GIF")
            );
            dest.write_all(&header)?;
            io::copy(&mut data.take(limit.saturating_sub(8) + 1), dest)?;
            Ok(())
        })
    })?;
    Ok(part.markdown)
}
