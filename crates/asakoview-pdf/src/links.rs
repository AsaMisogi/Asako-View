//! 单页 /Link 注释。所有 PDFium 句柄都在工作线程的借用期内使用，跨线程仅传值。
use crate::text::PageSpace;
use anyhow::Result;
use asakoview_core::{LinkTarget, PageLink, safe_link_uri, toc::PageLabels};
use pdfium_render::prelude::*;
use std::{collections::HashMap, ffi::c_ulong, ptr, sync::Arc};
#[cfg(test)]
mod tests;

/// 保留原始可选轴，不为目录上的每一条 /XYZ 预开目标页。点击后只校准一次。
#[derive(Debug, Clone, Copy)]
pub struct LinkLocation {
    pub(crate) page: usize,
    x: Option<f32>,
    y: Option<f32>,
}
impl LinkLocation {
    pub(crate) fn top(self, page: &PdfPage<'_>) -> Result<Option<f64>> {
        Ok(PageSpace::new(page)?.destination_top(self.x, self.y))
    }
}
#[derive(Default)]
pub struct NativeLinks {
    pub links: Vec<PageLink>,
    locations: HashMap<usize, LinkLocation>,
}
impl NativeLinks {
    /// 以本页链接序号索引，同页两个目标即使物理页相同，也可能落在不同的段落。
    pub fn location(&self, index: usize) -> Option<LinkLocation> {
        self.locations.get(&index).copied()
    }
}

pub(crate) fn extract(doc: FPDF_DOCUMENT, count: usize, page: &PdfPage<'_>) -> Result<NativeLinks> {
    let space = PageSpace::new(page)?;
    let b = page.bindings();
    let raw = b.get_handle_from_page(page);
    let mut result = NativeLinks::default();
    let mut pos = 0;
    // SAFETY: doc 是当前 page 的所属文档；枚举返回的链接、动作与目标由它们持有。
    // 下方仅使用 PDFium 写入的值，原生指针不随结果返回，也不承担释放责任。
    unsafe {
        let mut link = ptr::null_mut();
        while b.FPDFLink_Enumerate(raw, &mut pos, &mut link) != 0 && !link.is_null() {
            let mut rects = vec![];
            let add = |rects: &mut Vec<_>, xs: &[f32], ys: &[f32]| {
                if !xs.iter().chain(ys).all(|v| v.is_finite()) {
                    return;
                }
                let min = |v: &[f32]| v.iter().copied().fold(f32::INFINITY, f32::min);
                let max = |v: &[f32]| v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let r = space.rect(PdfRect::new_from_values(min(ys), min(xs), max(ys), max(xs)));
                if r.valid() && r.width > 0. && r.height > 0. {
                    rects.push(r);
                }
            };
            // QuadPoints 的两种常用绕序都按四点包围框解释。只有整组无效才回退到 Rect。
            for i in 0..b.FPDFLink_CountQuadPoints(link) {
                let mut q: FS_QUADPOINTSF = std::mem::zeroed();
                if b.FPDFLink_GetQuadPoints(link, i, &mut q) != 0 {
                    add(
                        &mut rects,
                        &[q.x1, q.x2, q.x3, q.x4],
                        &[q.y1, q.y2, q.y3, q.y4],
                    );
                }
            }
            if rects.is_empty() {
                let mut r: FS_RECTF = std::mem::zeroed();
                if b.FPDFLink_GetAnnotRect(link, &mut r) != 0 {
                    add(&mut rects, &[r.left, r.right], &[r.top, r.bottom]);
                }
            }
            if rects.is_empty() {
                continue;
            }
            let index = result.links.len();
            let target = target(b, doc, count, link, &mut result.locations, index)
                .unwrap_or(LinkTarget::Inactive);
            result.links.push(PageLink { rects, target });
        }
    }
    Ok(result)
}

// SAFETY: 仅由当前文档的链接枚举调用，句柄有效期同上。pdfium-render 未导出动作常量，
// 这里按 fpdf_doc.h 明列两种允许的动作，尤其不能对 GoToR 打开远端文件。
unsafe fn target(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    count: usize,
    link: FPDF_LINK,
    locations: &mut HashMap<usize, LinkLocation>,
    index: usize,
) -> Option<LinkTarget> {
    const PDFACTION_GOTO: c_ulong = 1;
    const PDFACTION_URI: c_ulong = 3;
    unsafe {
        // 直接 Dest（包括名字和字符串形式的命名目标）由 PDFium 在文档内解引用。
        let mut dest = b.FPDFLink_GetDest(doc, link);
        if dest.is_null() {
            let action = b.FPDFLink_GetAction(link);
            if action.is_null() {
                return None;
            }
            match b.FPDFAction_GetType(action) {
                PDFACTION_GOTO => dest = b.FPDFAction_GetDest(doc, action),
                PDFACTION_URI => {
                    let n = b.FPDFAction_GetURIPath(doc, action, ptr::null_mut(), 0);
                    if !(2..=16384).contains(&n) {
                        return None;
                    }
                    let mut bytes = vec![0u8; n as usize];
                    if b.FPDFAction_GetURIPath(doc, action, bytes.as_mut_ptr().cast(), n) != n
                        || bytes.pop() != Some(0)
                    {
                        return None;
                    }
                    let uri = String::from_utf8(bytes).ok()?;
                    return safe_link_uri(&uri).then_some(LinkTarget::Uri(uri));
                }
                _ => return None,
            }
        }
        if dest.is_null() {
            return None;
        }
        let page = usize::try_from(b.FPDFDest_GetDestPageIndex(doc, dest)).ok()?;
        if page >= count {
            return None;
        }
        let (mut hx, mut hy, mut hz) = (0, 0, 0);
        let (mut x, mut y, mut zoom) = (0., 0., 0.);
        let (x, y) = if b
            .FPDFDest_GetLocationInPage(dest, &mut hx, &mut hy, &mut hz, &mut x, &mut y, &mut zoom)
            != 0
        {
            ((hx != 0).then_some(x), (hy != 0).then_some(y))
        } else {
            // FitH / FitBH 有纵坐标，FitV / FitBV 在横放页上也可能给出落点。
            let mut n = 0;
            let mut p = [0.; 4];
            match b.FPDFDest_GetView(dest, &mut n, p.as_mut_ptr()) {
                3 | 7 if n >= 1 => (None, Some(p[0])),
                4 | 8 if n >= 1 => (Some(p[0]), None),
                5 if n == 4 => (Some(p[0]), Some(p[3])), // FitR: left bottom right top
                _ => (None, None),
            }
        };
        if x.is_some() || y.is_some() {
            locations.insert(index, LinkLocation { page, x, y });
        }
        Some(LinkTarget::Page { page, top: None })
    }
}

/// PDFium 只提供物理序号到标签的单向查询。首次确有候选行时才反建一次，
/// 按小批次让出工作线程，不加载页面、字形或位图；重开 Book 时自然重置。
#[derive(Default)]
pub(crate) struct Labels {
    next: usize,
    values: Arc<PageLabels>,
}
impl Labels {
    pub fn step(&mut self, doc: &PdfDocument<'_>) -> Option<Arc<PageLabels>> {
        let b = doc.bindings();
        let raw = b.get_handle_from_document(doc);
        let count = doc.pages().len() as usize;
        for i in self.next..(self.next + 64).min(count) {
            // SAFETY: 工作线程持有活动文档。标签长度按字节计，含末尾 UTF-16 NUL。
            let mut buffer = [0u16; 128];
            let n = unsafe { b.FPDF_GetPageLabel(raw, i as i32, buffer.as_mut_ptr().cast(), 256) }
                as usize;
            // 合法 PageLabels 数字树的首项必须从 0 开始。没有树只需这一次探测。
            if i == 0 && n == 0 {
                self.next = count;
                break;
            }
            self.next = i + 1;
            if !(4..=256).contains(&n) || !n.is_multiple_of(2) {
                continue;
            }
            if let Ok(label) = String::from_utf16(&buffer[..n / 2 - 1]) {
                Arc::make_mut(&mut self.values)
                    .entry(label)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(i));
            }
        }
        (self.next == count).then(|| self.values.clone())
    }
}
