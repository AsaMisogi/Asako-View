//! 字符、选区和搜索采用同一几何变换；搜索不为整本书建立逐字索引。
use anyhow::{Result, ensure};
use asakoview_core::{CharBox, PageMetrics, PageText, SearchMatch, TextRect, viewport::Rotation};
use pdfium_render::prelude::*;

struct PageSpace {
    crop: PdfRect,
    rotation: Rotation,
}
impl PageSpace {
    fn new(page: &PdfPage<'_>) -> Result<Self> {
        let rotation = match page.rotation()? {
            PdfPageRenderRotation::None => Rotation::R0,
            PdfPageRenderRotation::Degrees90 => Rotation::R90,
            PdfPageRenderRotation::Degrees180 => Rotation::R180,
            PdfPageRenderRotation::Degrees270 => Rotation::R270,
        };
        Ok(Self {
            crop: page.boundaries().bounding()?.bounds,
            rotation,
        })
    }
    fn rect(&self, r: PdfRect) -> TextRect {
        let rect = TextRect {
            x: (r.left().value - self.crop.left().value).into(),
            y: (self.crop.top().value - r.top().value).into(),
            width: r.width().value.into(),
            height: r.height().value.into(),
        };
        self.rotation.rect(
            rect,
            PageMetrics {
                width: self.crop.width().value.into(),
                height: self.crop.height().value.into(),
            },
        )
    }
}

pub(crate) fn extract(page: &PdfPage<'_>) -> Result<PageText> {
    let space = PageSpace::new(page)?;
    let text = page.text()?;
    let mut chars = Vec::with_capacity(text.len().max(0) as usize);
    for c in text.chars().iter() {
        let ch = c
            .unicode_char()
            .filter(|v| *v != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        let bounds = if ch.is_control() {
            None
        } else {
            c.tight_bounds()
                .or_else(|_| c.loose_bounds())
                .ok()
                .map(|r| space.rect(r))
        };
        chars.push(CharBox { ch, bounds });
    }
    Ok(PageText { chars })
}

// PDF 字框可能按反向书写顺序给出；非有限字框只舍弃几何，保留命中页与文摘序号。
fn search_rect(mut r: TextRect) -> Option<TextRect> {
    if r.width < 0. {
        r.x += r.width;
        r.width = -r.width;
    }
    if r.height < 0. {
        r.y += r.height;
        r.height = -r.height;
    }
    r.valid().then_some(r)
}

pub(crate) fn search_page(
    page: &PdfPage<'_>,
    index: usize,
    query: &str,
    batch: &mut crate::SearchBatch,
    preview: bool,
) -> Result<()> {
    ensure!(
        !query.is_empty() && !query.contains('\0'),
        "搜索词为空或包含空字符"
    );
    let text = page.text()?;
    if text.is_empty() {
        return Ok(());
    }
    let space = PageSpace::new(page)?;
    let search = text.search(query, &PdfSearchOptions::new())?;
    let hits = &mut batch.hits;
    let first = hits.len();
    while let Some(segments) = search.find_next() {
        let rects = segments
            .iter()
            .filter_map(|s| search_rect(space.rect(s.bounds())))
            .collect();
        hits.push(SearchMatch { page: index, rects });
    }
    if preview && hits.len() > first {
        // 每个命中页只提取一次纯文字，不去逐字查询坐标。断行/连字会让
        // BoundedText 与原生搜索的命中数不同；这种页只报位置，不能串错上下文。
        let all = text.all();
        let count = hits.len() - first;
        excerpts(&all, query, count, &mut batch.excerpts);
    }
    Ok(())
}

/// PDFium 可以跨中文字符间的排版空格或软换行匹配，并执行 Unicode 大小写无关搜索。
/// 先走连续文本，计数不一致时再压紧排版空白；仅改变列表文摘，不影响原始高亮坐标。
fn fold_with_map(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (byte_pos, ch) in text.char_indices() {
        for lc in ch.to_lowercase() {
            folded.push(lc);
            map.resize(folded.len(), byte_pos);
        }
    }
    (folded, map)
}

fn snippet(text: &str, at: usize) -> String {
    let at = text.floor_char_boundary(at);
    let left = text[..at].char_indices().rev().nth(6).map_or(0, |p| p.0);
    let right = text[at..]
        .char_indices()
        .nth(35)
        .map_or(text.len(), |p| at + p.0);
    text.get(left..right)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn excerpts(text: &str, query: &str, count: usize, output: &mut Vec<String>) {
    let start = output.len();
    for compact in [false, true] {
        let strip = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let compact_text;
        let compact_query;
        let (text, query) = if compact {
            compact_text = strip(text);
            compact_query = strip(query);
            (compact_text.as_str(), compact_query.as_str())
        } else {
            (text, query)
        };
        if query.is_empty() {
            break;
        }
        let folded_query = query.to_lowercase();
        if text.is_ascii() && query.is_ascii() {
            for (at, _) in text
                .to_ascii_lowercase()
                .match_indices(&folded_query)
                .take(count + 1)
            {
                output.push(snippet(text, at));
            }
        } else {
            let (folded_text, byte_map) = fold_with_map(text);
            for (folded_at, _) in folded_text.match_indices(&folded_query).take(count + 1) {
                let at = byte_map.get(folded_at).copied().unwrap_or(0);
                output.push(snippet(text, at));
            }
        }
        if output.len() == start + count {
            return;
        }
        output.truncate(start);
    }
    output.resize_with(start + count, String::new);
}

#[test]
fn cross_line_preview_does_not_shift_later_pages() {
    let mut result = vec!["前一页".into()];
    excerpts("有\r\n戏 剧", "戏剧", 1, &mut result);
    excerpts("字形缺失", "戏剧", 2, &mut result);
    assert_eq!(result, ["前一页", "有戏剧", "", ""]);
}

#[test]
fn unicode_case_insensitive_excerpts_preserve_context() {
    let mut result = vec![];
    excerpts("Hallo Über Welt", "über", 1, &mut result);
    excerpts("Café Paris", "CAFÉ", 1, &mut result);
    assert_eq!(result, ["Hallo Über Welt", "Café Paris"]);
}

#[test]
fn find_inverted_invalid_and_unicode() {
    let r = TextRect {
        x: 3.,
        y: 8.,
        width: -2.,
        height: -3.,
    };
    assert_eq!(
        search_rect(r),
        Some(TextRect {
            x: 1.,
            y: 5.,
            width: 2.,
            height: 3.
        })
    );
    assert!(search_rect(TextRect { x: f64::NAN, ..r }).is_none());
    assert!(
        search_rect(TextRect {
            height: f64::INFINITY,
            ..r
        })
        .is_none()
    );
    for at in [0, 1, 3, 5, usize::MAX] {
        assert_eq!(snippet("📚\r\n中", at), "📚 中");
    }
    let mut result = vec![];
    excerpts("İ📚\r\n中", "📚中", 1, &mut result);
    assert_eq!(result, ["İ📚中"]);
}
