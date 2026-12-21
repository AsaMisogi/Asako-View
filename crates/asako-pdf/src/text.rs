//! 字符、选区和搜索采用同一几何变换；搜索不为整本书建立逐字索引。
use anyhow::{Result, ensure};
use asako_core::{CharBox, PageMetrics, PageText, SearchMatch, TextRect, viewport::Rotation};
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

pub(crate) fn search_page(
    page: &PdfPage<'_>,
    index: usize,
    query: &str,
    hits: &mut Vec<SearchMatch>,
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
    while let Some(segments) = search.find_next() {
        let rects = segments.iter().map(|s| space.rect(s.bounds())).collect();
        hits.push(SearchMatch { page: index, rects });
    }
    Ok(())
}
