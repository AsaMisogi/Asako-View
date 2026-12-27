//! 原页用 MovePages 保留间接引用；只有复制和导入才从独立源取页。
use super::*;
use std::collections::HashSet;

fn image(
    b: &dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    page: FPDF_PAGE,
    path: &Path,
    size: PageMetrics,
) -> Result<()> {
    // 常见位图在解码前拦截超大尺寸；其他格式仍交由统一解码器按自身预算处理。
    if let Ok((w, h)) = image::image_dimensions(path) {
        ensure!(
            u64::from(w) * u64::from(h) <= 32 * 1024 * 1024,
            "图片尺寸超限"
        );
    }
    let mut rgba = asakoview_image::decode(path)?;
    let (w, h) = rgba.dimensions();
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 32 * 1024 * 1024,
        "图片尺寸超限"
    );
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2)
    }
    // SAFETY: SetBitmap 复制像素，页持有插入成功的对象，临时 BGRA 只在此作用域有效。
    unsafe {
        let bitmap =
            b.FPDFBitmap_CreateEx(w as _, h as _, 4, rgba.as_mut_ptr().cast(), (w * 4) as _);
        ensure!(!bitmap.is_null(), "图片位图创建失败");
        let _bitmap = Close(|| b.FPDFBitmap_Destroy(bitmap));
        let obj = b.FPDFPageObj_NewImageObj(doc);
        ensure!(!obj.is_null(), "图片对象创建失败");
        let guard = Close(|| b.FPDFPageObj_Destroy(obj));
        let scale = (size.width / w as f64).min(size.height / h as f64);
        let (w, h) = (w as f64 * scale, h as f64 * scale);
        ensure!(
            b.FPDFImageObj_SetBitmap(std::ptr::null_mut(), 0, obj, bitmap) != 0
                && b.FPDFPageObj_SetMatrix(
                    obj,
                    &FS_MATRIX {
                        a: w as _,
                        b: 0.,
                        c: 0.,
                        d: h as _,
                        e: ((size.width - w) / 2.) as _,
                        f: ((size.height - h) / 2.) as _
                    }
                ) != 0,
            "图片嵌入失败"
        );
        std::mem::forget(guard);
        ensure!(
            b.FPDFPage_InsertObjectAtIndex(page, obj, 0) != 0
                && b.FPDFPage_GenerateContent(page) != 0,
            "图片页生成失败"
        );
    }
    Ok(())
}

fn pdf_source<'a>(source: &'a Path, src: &'a PageSource) -> Option<(&'a Path, usize)> {
    match src {
        PageSource::Original { index } => Some((source, *index)),
        PageSource::ImportedPdf {
            path, page_index, ..
        } => Some((path, *page_index)),
        _ => None,
    }
}

fn import(
    pdfium: &Pdfium,
    dest: FPDF_DOCUMENT,
    at: i32,
    path: &Path,
    indices: &[i32],
) -> Result<()> {
    let from = pdfium.load_pdf_from_file(path, None)?;
    let b = pdfium.bindings();
    let input = doc_handle(&from);
    let count = from.pages().len() as usize;
    ensure!(
        indices.iter().all(|&i| (i as usize) < count),
        "导入 PDF 页码越界"
    );
    // SAFETY: 保持独立源流与索引数组存活至同步导入结束。
    unsafe {
        ensure!(
            b.FPDF_GetDocPermissions(input) & 16 != 0,
            "没有提取源页的权限"
        );
        ensure!(
            b.FPDF_ImportPagesByIndex(dest, input, indices.as_ptr(), indices.len().try_into()?, at)
                != 0,
            "导入 PDF 页面失败"
        );
    }
    Ok(())
}

pub(super) fn insert_blank_or_image(
    pdfium: &Pdfium,
    dest: &PdfDocument<'_>,
    at: usize,
    slot: &PageSlot,
    src: &PageSource,
) -> Result<()> {
    let b = pdfium.bindings();
    let doc = b.get_handle_from_document(dest);
    let index = at.try_into()?;
    match src {
        PageSource::Blank { .. } | PageSource::ImportedImage { .. } => {
            let size = slot.base_size;
            if let PageSource::Blank {
                width_pt,
                height_pt,
            } = src
            {
                ensure!(
                    (*width_pt, *height_pt) == (size.width, size.height),
                    "空白页尺寸不一致"
                );
            }
            unsafe {
                let p = b.FPDFPage_New(doc, index, size.width, size.height);
                ensure!(!p.is_null(), "无法新建页面");
                let _page = Close(|| b.FPDF_ClosePage(p));
                if let PageSource::ImportedImage { path, .. } = src {
                    image(b, doc, p, path, size)?;
                }
            }
        }
        _ => anyhow::bail!("空白页或图片页来源无效"),
    }
    Ok(())
}
pub(super) fn check_asset(src: &PageSource) -> Result<()> {
    if let PageSource::ImportedPdf {
        path, source_stamp, ..
    }
    | PageSource::ImportedImage { path, source_stamp } = src
    {
        ensure!(
            save::stamp(path)? == *source_stamp,
            "导入文件已变化：{}",
            path.display()
        );
    }
    Ok(())
}

pub(super) fn arrange<'a>(
    pdfium: &'a Pdfium,
    source: &Path,
    s: &EditSnapshot,
    selected: &[usize],
    cancel: &dyn Fn() -> Result<()>,
) -> Result<PdfDocument<'a>> {
    let b = pdfium.bindings();
    // load_pdf_from_file → load_pdf_from_reader → FPDF_LoadCustomDocument，File 由文档持有。
    let mut doc = pdfium.load_pdf_from_file(source, None)?;
    let n = doc.pages().len() as usize;
    let mut keep = HashSet::new();
    let mut ids = HashSet::new();
    ensure!(!selected.is_empty(), "不能删除全部页面");
    for &i in selected {
        let slot = s.pages.get(i).context("选页越界")?;
        ensure!(ids.insert(slot.id), "页面 ID 重复");
        let PageMetrics { width, height } = slot.base_size;
        ensure!(
            width.is_finite() && height.is_finite() && width > 0. && height > 0.,
            "页面尺寸无效"
        );
        if let PageSource::Original { index } = slot.source {
            ensure!(
                index < n && keep.insert(index),
                "原页越界或重复，请用复制页"
            );
        }
    }
    let raw = b.get_handle_from_document(&doc);
    let split = selected.len() != s.pages.len() || selected.iter().copied().ne(0..s.pages.len());
    // SAFETY: 重排期间没有任何页句柄；删除从后往前，移动只向已定稿的前缀末尾插入。
    unsafe {
        ensure!(b.FPDF_GetDocPermissions(raw) & 8 != 0, "文档禁止修改");
        ensure!(b.FPDF_GetSignatureCount(raw) == 0, "不能修改已签名文档");
        // 拆分时另建容器，只导入指定的页，避免留下未选页面的目录、附件或隐藏引用。
        if split || keep.is_empty() {
            keep.clear();
            doc = pdfium.create_new_pdf()?;
        } else {
            for i in (0..n).rev() {
                if !keep.contains(&i) {
                    cancel()?;
                    b.FPDFPage_Delete(doc_handle(&doc), i.try_into()?);
                }
            }
        }
    }
    let raw = doc_handle(&doc);
    let mut order: Vec<_> = (0..n).filter(|i| keep.contains(i)).collect();
    ensure!(doc.pages().len() as usize == order.len(), "删除页面失败");
    let mut fixed = 0;
    let mut at = 0;
    while at < selected.len() {
        let i = selected[at];
        cancel()?;
        let slot = &s.pages[i];
        if let PageSource::Original { index } = slot.source
            && !keep.is_empty()
        {
            if order[fixed] != index {
                let pos = fixed
                    + order[fixed..]
                        .iter()
                        .position(|v| *v == index)
                        .context("页序不一致")?;
                let from = i32::try_from(at + pos - fixed)?;
                ensure!(
                    unsafe { b.FPDF_MovePages(raw, &from, 1, at.try_into()?) } != 0,
                    "移动页面失败"
                );
                order[fixed..=pos].rotate_right(1);
            }
            fixed += 1;
        } else {
            let src = s.source(slot)?;
            check_asset(src)?;
            if let Some((path, index)) = pdf_source(source, src) {
                // 同一个文件的相邻导入只打开一次；限制批长，避免取消请求等完整本书。
                let mut indices = vec![i32::try_from(index)?];
                for &next in selected[at + 1..].iter().take(63) {
                    let next = &s.pages[next];
                    if !keep.is_empty() && matches!(next.source, PageSource::Original { .. }) {
                        break;
                    }
                    let src = s.source(next)?;
                    let Some((other, index)) = pdf_source(source, src) else {
                        break;
                    };
                    let index = i32::try_from(index)?;
                    if other != path || indices.contains(&index) {
                        break;
                    }
                    check_asset(src)?;
                    indices.push(index);
                }
                import(pdfium, raw, at.try_into()?, path, &indices)?;
                at += indices.len();
                continue;
            }
            insert_blank_or_image(pdfium, &doc, at, slot, src)?;
        }
        at += 1;
    }
    ensure!(
        doc.pages().len() as usize == selected.len(),
        "输出页数不一致"
    );
    Ok(doc)
}
