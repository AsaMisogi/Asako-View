//! 写回只在 PDFium 工作线程中进行。用独立的文件流打开事务文档；不序列化阅读句柄，
//! 也不从整书构建 Vec。PDFium 高层封装未公开 InkList 写入，因此这一处直接借用其绑定。
use anyhow::{Context, Result, ensure};
use asakoview_core::annotation::{LocalMark, Mark, NativeLayer};
use pdfium_render::prelude::*;
use std::{
    ffi::{c_ulong, c_void},
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

pub(super) type Stamp = asakoview_core::storage::Version;

/// 副本的写入授权在确认目标路径时确定，排队、回读、重试均不能扩大授权。
/// 自动补 .pdf 的路径没有经过覆盖确认，必须使用 CreateNewOnly。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveTargetExpectation {
    CreateNewOnly,
    /// 只允许替换用户确认的那一版。确认后删除也属于冲突，不能变成新建。
    OverwriteExpected(asakoview_core::storage::Version),
}

impl From<Option<asakoview_core::storage::Version>> for SaveTargetExpectation {
    fn from(version: Option<Stamp>) -> Self {
        version.map_or(Self::CreateNewOnly, Self::OverwriteExpected)
    }
}

pub(super) fn stamp(path: &Path) -> Result<Stamp> {
    let info = fs::metadata(path)?;
    Ok((info.len(), info.modified()?))
}

// 两个 C 回调均在调用线程同步完成。读流和访问表存活至 CloseDocument；写表位于
// repr(C) 首字段，PDFium 不持有 SaveAsCopy 返回后的指针。错误必须返回 0，不能跨 FFI unwind。
unsafe extern "C" fn read(param: *mut c_void, pos: c_ulong, buf: *mut u8, n: c_ulong) -> i32 {
    let file = unsafe { &mut *param.cast::<File>() };
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf, n as usize) };
    file.seek(SeekFrom::Start(pos.into()))
        .and_then(|_| file.read_exact(bytes))
        .is_ok() as i32
}
#[repr(C)]
struct Sink<'a> {
    api: FPDF_FILEWRITE,
    file: &'a mut File,
    failed: bool,
}
unsafe extern "C" fn write(api: *mut FPDF_FILEWRITE, buf: *const c_void, n: c_ulong) -> i32 {
    let sink = unsafe { &mut *api.cast::<Sink>() };
    if n != 0 {
        let bytes = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), n as usize) };
        sink.failed |= sink.file.write_all(bytes).is_err();
    }
    (!sink.failed) as i32
}
/// 每个已成功创建的句柄被下层借用，出错时也按标注、页、文档的顺序释放。
pub(crate) struct Close<F: FnMut()>(pub(crate) F);
impl<F: FnMut()> Drop for Close<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}

pub(super) fn atomic(
    pdfium: &Pdfium,
    source: &Path,
    copy: Option<(&Path, SaveTargetExpectation)>,
    expected: Stamp,
    count: usize,
    layer: &NativeLayer,
    marks: &[LocalMark],
) -> Result<Stamp> {
    let (target, baseline) = target_for(source, copy, expected)?;
    let mut temp = stage(target)?;
    let b = pdfium.bindings();
    // 按页分桶，包含已全部删除的旧页；大批量笔迹不对每一页重扫全部标注。
    let mut pages = std::collections::BTreeMap::<usize, Vec<&LocalMark>>::new();
    for &i in &layer.pages {
        pages.entry(i).or_default();
    }
    for mark in marks {
        pages.entry(mark.annotation.page).or_default().push(mark);
    }
    let prefix = layer.prefix();
    let mut headers = std::collections::BTreeMap::new();
    {
        let mut file = File::open(source)?;
        let mut reader = FPDF_FILEACCESS {
            m_FileLen: expected.0.try_into()?,
            m_GetBlock: Some(read),
            m_Param: std::ptr::from_mut(&mut file).cast(),
        };
        // SAFETY: 下列 FPDF 句柄都来自同一个绑定；使用前判空，借用的缓冲区不跨出本作用域。
        unsafe {
            let doc = b.FPDF_LoadCustomDocument(&mut reader, None);
            ensure!(!doc.is_null(), "无法打开写回源文件");
            let _doc = Close(|| b.FPDF_CloseDocument(doc));
            ensure!(
                b.FPDF_GetPageCount(doc) as usize == count,
                "源文件页数已变化"
            );
            for (&i, items) in &pages {
                ensure!(i < count, "标注页码越界：{}", i + 1);
                let page = b.FPDF_LoadPage(doc, i.try_into()?);
                ensure!(!page.is_null(), "无法读取第 {} 页", i + 1);
                let _page = Close(|| b.FPDF_ClosePage(page));
                // 单独保存批注不能损坏原页的受管真字和规则。
                headers.insert(i, crate::edit::header::scan(b, page, true)?);
                replace_marks(b, page, &prefix, items)?;
            }
            write_document(b, doc, temp.as_file_mut(), 0)?;
        }
    }
    temp.as_file().sync_all()?;
    {
        let doc = pdfium
            .load_pdf_from_file(temp.path(), None)
            .context("临时 PDF 重开失败")?;
        ensure!(doc.pages().len() as usize == count, "回读页数不一致");
        for (&i, items) in &pages {
            let page = doc.pages().get(i.try_into()?)?;
            verify_marks(&page, i, &prefix, items)?;
            crate::edit::header::verify(
                &headers[&i],
                &crate::edit::header::scan(b, b.get_handle_from_page(&page), true)?,
            )?;
        }
    }
    publish(temp.into_temp_path(), source, target, baseline, expected)
}

pub(crate) fn target_for<'a>(
    source: &'a Path,
    copy: Option<(&'a Path, SaveTargetExpectation)>,
    expected: Stamp,
) -> Result<(&'a Path, Option<Stamp>)> {
    // 新建的 None 直通 commit_checked 的 persist_noclobber；绝不在工作线程
    // 重新采集基线。即使目标在最后一次检查与提交之间出现也不能覆盖。
    let (target, baseline) = match copy {
        None => (source, Some(expected)),
        Some((path, SaveTargetExpectation::CreateNewOnly)) => (path, None),
        Some((path, SaveTargetExpectation::OverwriteExpected(v))) => (path, Some(v)),
    };
    if copy.is_some() && target.try_exists()? {
        ensure!(
            target.canonicalize()? != source.canonicalize()?,
            "副本不能覆盖原书"
        );
    }
    use asakoview_core::FileIssue;
    let current = stamp(source).map_err(|e| {
        let missing = e
            .downcast_ref::<std::io::Error>()
            .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound);
        e.context(if missing {
            FileIssue::PdfChanged
        } else {
            FileIssue::PdfBusy
        })
    })?;
    ensure!(current == expected, FileIssue::PdfChanged);
    Ok((target, baseline))
}

pub(crate) fn stage(target: &Path) -> Result<tempfile::NamedTempFile> {
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::Builder::new()
        .prefix(".")
        .suffix(".asakoview.tmp")
        .make_in(dir, |path| {
            File::options()
                .create_new(true)
                .read(true)
                .write(true)
                .open(path)
        })?;
    Ok(temp)
}
pub(crate) fn replace_marks(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    prefix: &str,
    items: &[&LocalMark],
) -> Result<()> {
    // SAFETY: 调用者保证该事务页存活；注释先关闭再移除。
    unsafe {
        for j in (0..b.FPDFPage_GetAnnotCount(page)).rev() {
            let owned = {
                let a = b.FPDFPage_GetAnnot(page, j);
                if a.is_null() {
                    continue;
                }
                let _a = Close(|| b.FPDFPage_CloseAnnot(a));
                let mut buf = [0u16; 128];
                let len = b.FPDFAnnot_GetStringValue(a, "NM", buf.as_mut_ptr(), 256) as usize;
                len <= 256 && String::from_utf16_lossy(&buf[..len / 2]).starts_with(prefix)
            };
            if owned {
                ensure!(b.FPDFPage_RemoveAnnot(page, j) != 0, "无法替换旧标注");
            }
        }
        let space = Space::new(b, page)?;
        for mark in items {
            add(b, page, &space, mark, prefix)?;
        }
    }
    Ok(())
}
pub(crate) fn write_document(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    file: &mut File,
    flags: u32,
) -> Result<()> {
    // SAFETY: 回调只在此次同步 SaveAsCopy 期间借用局部写表。
    unsafe {
        let mut sink = Sink {
            api: FPDF_FILEWRITE {
                version: 1,
                WriteBlock: Some(write),
            },
            file,
            failed: false,
        };
        ensure!(
            b.FPDF_SaveAsCopy(doc, std::ptr::from_mut(&mut sink).cast(), flags) != 0
                && !sink.failed,
            "临时文件写入失败"
        );
    }
    Ok(())
}
pub(crate) fn verify_marks(
    page: &PdfPage<'_>,
    i: usize,
    prefix: &str,
    items: &[&LocalMark],
) -> Result<()> {
    // 核对对象身份与类型，而不只统计数量。不同阅读器的外来对象不参与比对。
    let mut pending: std::collections::HashMap<_, _> = items
        .iter()
        .map(|m| (format!("{prefix}{}", m.annotation.id), &m.annotation.mark))
        .collect();
    ensure!(pending.len() == items.len(), "第 {} 页标注 ID 重复", i + 1);
    for a in page.annotations().iter() {
        let Some(name) = a.name().filter(|s| s.starts_with(prefix)) else {
            continue;
        };
        let mark = pending.remove(&name).context("出现重复或意外标注")?;
        ensure!(
            a.annotation_type() == subtype(mark),
            "第 {} 页标注类型不一致",
            i + 1
        );
        match mark {
            Mark::Note { text, .. } => ensure!(
                a.contents().as_deref() == Some(text.as_str()),
                "批注文字回读不一致"
            ),
            Mark::Highlight(rows) | Mark::Underline(rows) | Mark::Strikeout(rows) => {
                ensure!(a.attachment_points().len() == rows.len(), "标注行数不一致")
            }
            Mark::Ink { .. } => {}
        }
    }
    ensure!(pending.is_empty(), "第 {} 页缺少标注", i + 1);
    Ok(())
}
pub(crate) fn publish(
    tmp: tempfile::TempPath,
    source: &Path,
    target: &Path,
    baseline: Option<Stamp>,
    expected: Stamp,
) -> Result<Stamp> {
    use asakoview_core::FileIssue;
    // Windows 关闭写句柄后才保证最终修改时间可见。
    use asakoview_core::storage::{self, Changed};
    if baseline.is_none() {
        return storage::commit_checked(tmp, target, baseline, || {
            stamp(source).is_ok_and(|s| s == expected)
        });
    }
    // 阅读句柄仍开着：保留 std 的同卷 rename（Windows 支持替换共享删除的
    // 打开文件），不能改为 tempfile 的 MoveFileExW，否则第二次保存可能拒绝访问。
    let saved = stamp(&tmp)?;
    for attempt in 1..=5 {
        let source_changed = !stamp(source).is_ok_and(|s| s == expected);
        if source_changed || !storage::version(target).is_ok_and(|v| v == baseline) {
            let changed = Changed(tmp.keep()?);
            return if source_changed {
                Err(anyhow::Error::new(changed).context(FileIssue::PdfChanged))
            } else {
                Err(changed.into())
            };
        }
        match fs::rename(&tmp, target) {
            Ok(()) => return Ok(saved),
            Err(e) if attempt < 5 && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(std::time::Duration::from_millis(40 * attempt));
            }
            Err(e) => return Err(e).context(FileIssue::PdfBusy),
        }
    }
    unreachable!()
}
pub(crate) struct Space {
    pub crop: FS_RECTF,
    pub rot: i32,
}
impl Space {
    pub fn new(b: &dyn PdfiumLibraryBindings, page: FPDF_PAGE) -> Result<Self> {
        // SAFETY: 仅查询当前打开页的值，不保留其句柄。
        unsafe {
            let mut crop = FS_RECTF {
                left: 0.,
                right: 0.,
                top: 0.,
                bottom: 0.,
            };
            ensure!(
                b.FPDF_GetPageBoundingBox(page, &mut crop) != 0,
                "页面边界无效"
            );
            let space = Space {
                crop,
                rot: b.FPDFPage_GetRotation(page),
            };
            ensure!((0..4).contains(&space.rot), "页面旋转无效");
            Ok(space)
        }
    }
    /// 反解 CropBox 与文档固有的 /Rotate；阅读器自己的旋转已在鼠标命中时抵消。
    pub fn point(&self, x: f64, y: f64) -> FS_POINTF {
        let FS_RECTF {
            left: l,
            right: r,
            top: t,
            bottom: b,
        } = self.crop;
        let (x, y) = (x as f32, y as f32);
        let (x, y) = match self.rot {
            1 => (l + y, b + x),
            2 => (r - x, b + y),
            3 => (r - y, t - x),
            _ => (l + x, t - y),
        };
        FS_POINTF { x, y }
    }
    fn normalized(&self, (x, y): (f64, f64)) -> FS_POINTF {
        let w = f64::from(self.crop.right - self.crop.left);
        let h = f64::from(self.crop.top - self.crop.bottom);
        if self.rot % 2 == 0 {
            self.point(x * w, y * h)
        } else {
            self.point(x * h, y * w)
        }
    }
}
fn subtype(mark: &Mark) -> PdfPageAnnotationType {
    use PdfPageAnnotationType as T;
    match mark {
        Mark::Highlight(_) => T::Highlight,
        Mark::Underline(_) => T::Underline,
        Mark::Strikeout(_) => T::Strikeout,
        Mark::Ink { .. } => T::Ink,
        Mark::Note { .. } => T::Text,
    }
}
fn add(
    b: &dyn PdfiumLibraryBindings,
    page: FPDF_PAGE,
    s: &Space,
    item: &LocalMark,
    prefix: &str,
) -> Result<()> {
    use PdfPageAnnotationType as T;
    let m = &item.annotation;
    let kind = subtype(&m.mark);
    let ([r, g, blue], opacity) = m.color.rgba();
    let alpha = if kind == T::Highlight {
        (255. * opacity) as u32
    } else {
        255
    };
    let mut rect = FS_RECTF {
        left: f32::MAX,
        bottom: f32::MAX,
        right: f32::MIN,
        top: f32::MIN,
    };
    let mut include = |p: FS_POINTF, pad: f32| {
        rect.left = rect.left.min(p.x - pad);
        rect.right = rect.right.max(p.x + pad);
        rect.bottom = rect.bottom.min(p.y - pad);
        rect.top = rect.top.max(p.y + pad);
    };
    // SAFETY: page 是本事务尚未关闭的页面；PDFium 立即复制点、字符串与矩形。
    unsafe {
        let a = b.FPDFPage_CreateAnnot(page, kind as i32);
        ensure!(!a.is_null(), "无法创建 {kind:?}");
        let _a = Close(|| b.FPDFPage_CloseAnnot(a));
        ensure!(
            b.FPDFAnnot_SetFlags(a, 4) != 0
                && b.FPDFAnnot_SetStringValue_str(a, "NM", &format!("{prefix}{}", m.id)) != 0
                && b.FPDFAnnot_SetColor(a, 0, r.into(), g.into(), blue.into(), alpha) != 0,
            "标注属性写入失败"
        );
        // 墨迹的 excerpt 是侧栏生成的“手绘笔迹 · … pt”，不是用户评论。
        // Edge 会把带 /Contents 的每一笔显示为气泡。笔迹省略正文与作者字段，
        // 仍保留 /NM 供下次按笔记本替换，以及下方的原生 /InkList 和笔宽。
        let contents = match &m.mark {
            Mark::Ink { .. } => None,
            Mark::Note { text, .. } => Some(text),
            _ => Some(&item.excerpt),
        };
        if let Some(contents) = contents {
            ensure!(
                b.FPDFAnnot_SetStringValue_str(a, "T", "AsakoView") != 0
                    && b.FPDFAnnot_SetStringValue_str(a, "Contents", contents) != 0,
                "标注属性写入失败"
            );
        }
        match &m.mark {
            Mark::Highlight(rows) | Mark::Underline(rows) | Mark::Strikeout(rows) => {
                for line in rows {
                    let (x, y) = (line.x, line.y);
                    let (u, v) = (x + line.width, y + line.height);
                    // PDFium/Acrobat 采用 Z 序：左上、右上、左下、右下，逐行追加。
                    let [p, q, h, k] = [s.point(x, y), s.point(u, y), s.point(x, v), s.point(u, v)];
                    for pt in [p, q, h, k] {
                        include(pt, 1.)
                    }
                    let quad = FS_QUADPOINTSF {
                        x1: p.x,
                        y1: p.y,
                        x2: q.x,
                        y2: q.y,
                        x3: h.x,
                        y3: h.y,
                        x4: k.x,
                        y4: k.y,
                    };
                    ensure!(
                        b.FPDFAnnot_AppendAttachmentPoints(a, &quad) != 0,
                        "QuadPoints 写入失败"
                    );
                }
            }
            Mark::Note {
                position: (x, y), ..
            } => {
                include(s.point(*x, *y), 0.);
                include(s.point(x + 18., y + 18.), 0.);
            }
            Mark::Ink { strokes, width } => {
                ensure!(
                    *width > 0. && b.FPDFAnnot_SetBorder(a, 0., 0., *width as f32) != 0,
                    "笔宽写入失败"
                );
                for stroke in strokes {
                    let points: Vec<_> = stroke.iter().map(|&xy| s.normalized(xy)).collect();
                    for &pt in &points {
                        include(pt, *width as f32);
                    }
                    ensure!(
                        !points.is_empty()
                            && b.FPDFAnnot_AddInkStroke(a, points.as_ptr(), points.len() as _) >= 0,
                        "InkList 写入失败"
                    );
                }
            }
        }
        ensure!(
            rect.left < rect.right && rect.bottom < rect.top && b.FPDFAnnot_SetRect(a, &rect) != 0,
            "无效的标注边界"
        );
    }
    Ok(())
}
