//! 字符、选区和搜索采用同一几何变换；搜索不为整本书建立逐字索引。
use anyhow::{Result, ensure};
use asakoview_core::{CharBox, PageMetrics, PageText, SearchMatch, TextRect, viewport::Rotation};
use pdfium_render::prelude::*;

pub(crate) struct PageSpace {
    crop: PdfRect,
    rotation: Rotation,
}
impl PageSpace {
    pub(crate) fn new(page: &PdfPage<'_>) -> Result<Self> {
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
    /// /XYZ 的 null 表示保留此轴而不是 0。原页横放后纵轴来自 PDF 的 x，
    /// 此时缺 x 就按普通跳页处理，不用 y 或整页高度猜一个错误位置。
    pub(crate) fn destination_top(&self, x: Option<f32>, y: Option<f32>) -> Option<f64> {
        let (top, height) = match self.rotation {
            Rotation::R0 => (self.crop.top().value - y?, self.crop.height()),
            Rotation::R90 => (x? - self.crop.left().value, self.crop.width()),
            Rotation::R180 => (y? - self.crop.bottom().value, self.crop.height()),
            Rotation::R270 => (self.crop.right().value - x?, self.crop.width()),
        };
        (top.is_finite() && height.value > 0.).then(|| top.clamp(0., height.value) as f64)
    }
    pub(crate) fn rect(&self, r: PdfRect) -> TextRect {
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

/// 对应一个按页发布的批次。offsets 与 hits 等长，保存 PDFium 的字符下标，
/// 不把它当成 UTF-8 字节或用字符串再搜一遍猜序号。
#[derive(Default)]
pub struct PositionBatch {
    pub hits: Vec<SearchMatch>,
    pub offsets: Vec<i32>,
}

#[derive(Default)]
pub(crate) struct Scan {
    pub positions: PositionBatch,
    pub excerpts: Vec<String>,
    pub page: usize,
    resume: i32,
}

fn advance(at: i32, len: i32, min: i32, total: i32) -> Result<i32> {
    let end = at.checked_add(len);
    ensure!(
        at >= min && len > 0 && end.is_some_and(|n| n <= total),
        "PDF 搜索区间未前进或超出文字页"
    );
    Ok(at + len)
}

/// 返回 true 表示已完成整页。只在命中边界让出；未完成的一页不发布，
/// 否则可见列表无法判断该页最后一处的序号。所有原生句柄在让出前已释放。
pub(crate) fn search_page(
    page: &PdfPage<'_>,
    query: &str,
    scan: &mut Scan,
    legacy_preview: bool,
    positions: bool,
    cancelled: impl Fn() -> bool,
    mut interrupt: impl FnMut() -> bool,
) -> Result<bool> {
    ensure!(
        !query.is_empty() && !query.contains('\0'),
        "搜索词为空或包含空字符"
    );
    let b = page.bindings();
    // 高层 find_next 只公开几何，重叠字框和空字框都不能用来判断进度。
    // 在同一线程使用等价的底层接口，检查真正的字符区间；逆序释放搜索、文字页。
    // SAFETY：page 覆盖整个调用，指针均经判空；GetRect 只写四个局部 double。
    unsafe {
        let text = b.FPDFText_LoadPage(b.get_handle_from_page(page));
        ensure!(!text.is_null(), "读取文字页失败");
        let _text = crate::save::Close(|| b.FPDFText_ClosePage(text));
        let count = b.FPDFText_CountChars(text);
        ensure!(count >= 0, "文字页长度无效");
        if count == 0 {
            return Ok(true);
        }
        let space = PageSpace::new(page)?;
        let search = b.FPDFText_FindStart_str(text, query, 0, scan.resume);
        ensure!(!search.is_null(), "初始化搜索失败");
        let _search = crate::save::Close(|| b.FPDFText_FindClose(search));
        let mut min = scan.resume;
        let mut round = 0;
        let hits = &mut scan.positions.hits;
        while !cancelled() && b.FPDFText_FindNext(search) != 0 {
            let at = b.FPDFText_GetSchResultIndex(search);
            let len = b.FPDFText_GetSchCount(search);
            min = advance(at, len, min, count)?;
            let n = b.FPDFText_CountRects(text, at, len);
            let mut rects = Vec::with_capacity(n.clamp(0, 4) as usize);
            for i in 0..n {
                if cancelled() {
                    return Err(crate::Cancelled.into());
                }
                let (mut l, mut t, mut r, mut bot) = (0., 0., 0., 0.);
                if b.FPDFText_GetRect(text, i, &mut l, &mut t, &mut r, &mut bot) != 0
                    && let Some(rect) = search_rect(space.rect(PdfRect::new_from_values(
                        bot as f32, l as f32, t as f32, r as f32,
                    )))
                {
                    rects.push(rect);
                }
            }
            hits.push(SearchMatch {
                page: scan.page,
                rects,
            });
            if positions {
                scan.positions.offsets.push(at);
            }
            round += 1;
            if round % 32 == 0 && min < count && interrupt() {
                scan.resume = min;
                return Ok(false);
            }
        }
        if cancelled() {
            return Err(crate::Cancelled.into());
        }
    }
    scan.resume = 0;
    if legacy_preview && scan.positions.hits.len() > scan.excerpts.len() {
        // 仅显式使用旧版带摘录 API 的调用者保留原契约；阅读窗口走位置流。
        let count = scan.positions.hits.len() - scan.excerpts.len();
        excerpts(&page.text()?.all(), query, count, &mut scan.excerpts);
    }
    Ok(true)
}

/// 列表按页、每次最多 64 处请求。按 PDFium 原始字符下标直接读取附近文字，
/// 不为密集页建立整页字符串或字符框。排版换行、连字都不会把后续序号错配。
pub(crate) fn previews(
    page: &PdfPage<'_>,
    offsets: &[i32],
    cancelled: impl Fn() -> bool,
) -> Result<Vec<String>> {
    ensure!(offsets.len() <= 64, "预览请求过大");
    let b = page.bindings();
    // SAFETY：只在当前页存活时访问文字句柄，逐次检查字符范围。
    unsafe {
        let text = b.FPDFText_LoadPage(b.get_handle_from_page(page));
        ensure!(!text.is_null(), "读取文字页失败");
        let _text = crate::save::Close(|| b.FPDFText_ClosePage(text));
        let total = b.FPDFText_CountChars(text);
        let mut out = Vec::with_capacity(offsets.len());
        for &at in offsets {
            if cancelled() {
                return Err(crate::Cancelled.into());
            }
            ensure!((0..total).contains(&at), "摘录位置已失效");
            let mut s = String::new();
            let mut space = false;
            for i in (at - 7).max(0)..at.saturating_add(35).min(total) {
                let Some(c) = char::from_u32(b.FPDFText_GetUnicode(text, i)).filter(|c| *c != '\0')
                else {
                    continue;
                };
                if c.is_whitespace() {
                    space = !s.is_empty();
                    continue;
                }
                if space {
                    s.push(' ');
                    space = false;
                }
                s.push(c);
            }
            out.push(s);
        }
        Ok(out)
    }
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

#[test]
fn rejected_ranges_cannot_spin_or_overflow() {
    assert_eq!(advance(3, 2, 3, 5).unwrap(), 5);
    for (at, n) in [(2, 1), (3, 0), (3, -1), (3, 3), (i32::MAX, 1)] {
        assert!(advance(at, n, 3, 5).is_err());
    }
}
