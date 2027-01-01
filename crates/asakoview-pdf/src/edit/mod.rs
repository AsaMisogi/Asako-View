//! PDF 编辑只在 worker 执行。探测、单页预览与最终写入分别持有独立文件流。
mod apply;
pub(crate) mod export;
mod font;
pub(crate) mod header;
mod pages;
mod probe;

use crate::{
    SaveTargetExpectation, renderer,
    save::{self, Close, Space},
};
use anyhow::{Context, Result, ensure};
use asakoview_core::{
    PageMetrics, Raster, TextRect, annotation::LocalMark, pdf_edit::*, tile::Region,
    viewport::Rotation,
};
use pdfium_render::prelude::*;
use std::{collections::BTreeMap, path::Path};

fn doc_handle(doc: &PdfDocument<'_>) -> FPDF_DOCUMENT {
    doc.bindings().get_handle_from_document(doc)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restriction {
    Encrypted,
    ReadOnly,
    Signed,
}
pub(crate) fn restriction(doc: &PdfDocument<'_>) -> Option<Restriction> {
    let b = doc.bindings();
    let raw = doc_handle(doc);
    // SAFETY: 在活动只读文档上查询，不对 UI 暴露任何句柄。
    unsafe {
        if b.FPDF_GetSecurityHandlerRevision(raw) >= 0 {
            Some(Restriction::Encrypted)
        } else if b.FPDF_GetDocPermissions(raw) & 8 == 0 {
            Some(Restriction::ReadOnly)
        } else if b.FPDF_GetSignatureCount(raw) != 0 {
            Some(Restriction::Signed)
        } else {
            None
        }
    }
}
fn check_edit(doc: &PdfDocument<'_>) -> Result<()> {
    match restriction(doc) {
        Some(Restriction::Encrypted) => anyhow::bail!("不能编辑加密 PDF"),
        Some(Restriction::Signed) => anyhow::bail!("不能修改已签名文档"),
        Some(Restriction::ReadOnly) => anyhow::bail!("文档禁止修改"),
        None => Ok(()),
    }
}
fn has_layer(s: &EditSnapshot, slot: &PageSlot) -> Result<bool> {
    Ok(
        matches!(s.source(slot)?,PageSource::Original{index} if s.original_layer.pages.contains(index)),
    )
}
fn rotate(page: &PdfPage<'_>, turn: Rotation) -> Result<()> {
    if turn == Rotation::R0 {
        return Ok(());
    }
    let b = page.bindings();
    let p = b.get_handle_from_page(page);
    unsafe {
        let old = b.FPDFPage_GetRotation(p);
        ensure!((0..4).contains(&old), "源页旋转无效");
        let angle = (old + turn as i32) % 4;
        b.FPDFPage_SetRotation(p, angle);
        ensure!(b.FPDFPage_GetRotation(p) == angle, "旋转没有生效");
    }
    Ok(())
}

/// 仅打开点击页。原页按需加载而非导入，保留原表单资源、裁切框和对象索引。
fn single<'a>(
    pdfium: &'a Pdfium,
    path: &Path,
    s: &EditSnapshot,
    slot: &PageSlot,
) -> Result<(PdfDocument<'a>, usize)> {
    let src = s.source(slot)?;
    let PageMetrics { width, height } = slot.base_size;
    ensure!(
        width.is_finite() && height.is_finite() && width > 0. && height > 0.,
        "页面尺寸无效"
    );
    pages::check_asset(src)?;
    let (doc, i) = match src {
        PageSource::Original { index } => (pdfium.load_pdf_from_file(path, None)?, *index),
        PageSource::ImportedPdf {
            path, page_index, ..
        } => (pdfium.load_pdf_from_file(path, None)?, *page_index),
        _ => {
            let doc = pdfium.create_new_pdf()?;
            pages::insert_blank_or_image(pdfium, &doc, 0, slot, src)?;
            (doc, 0)
        }
    };
    Ok((doc, i))
}
pub(crate) fn probe_page(
    pdfium: &Pdfium,
    path: &Path,
    s: &EditSnapshot,
    id: PageId,
) -> Result<PdfEditProbe> {
    let slot = s
        .pages
        .iter()
        .find(|slot| slot.id == id)
        .context("探测页不存在")?;
    let (doc, i) = single(pdfium, path, s, slot)?;
    let page = doc.pages().get(i.try_into()?)?;
    probe::scan(&page, id)
}

pub(crate) fn preview(
    pdfium: &Pdfium,
    path: &Path,
    s: &EditSnapshot,
    id: PageId,
    region: Region,
) -> Result<Raster> {
    let slot = s
        .pages
        .iter()
        .find(|slot| slot.id == id)
        .context("预览页不存在")?;
    let (doc, i) = single(pdfium, path, s, slot)?;
    let page = doc.pages().get(i.try_into()?)?;
    let b = page.bindings();
    let raw = doc_handle(&doc);
    let at = s.pages.iter().position(|p| p.id == id).unwrap();
    let plan = header::Plan {
        mode: &s.header_footer,
        i: at,
        n: s.pages.len(),
        size: slot.size(),
    };
    let mut fonts = font::Fonts::new(b, raw, s.changes.get(&id).into_iter(), plan.chars()?);
    if s.changes.contains_key(&id) || s.header_footer != HeaderFooter::Keep {
        apply::apply(
            raw,
            &page,
            id,
            s.changes.get(&id).unwrap_or(&PageChanges::default()),
            slot.turn,
            plan,
            &mut fonts,
        )?;
    } else {
        rotate(&page, slot.turn)?;
    }
    if has_layer(s, slot)? {
        // 预览上方由前端画本地矢量层，底图不能再画一次。
        save::replace_marks(
            b,
            b.get_handle_from_page(&page),
            &s.original_layer.prefix(),
            &[],
        )?;
    }
    renderer::region(&page, region)
}

/// 从同一草稿制作 PDF（含选页）。完成二次打开验证前，目标文件仍未触碰。
/// 回调收到 None 时只检查取消，收到 Some 时同时报告当前页与选中页数。
fn stage_pdf(
    pdfium: &Pdfium,
    path: &Path,
    s: &EditSnapshot,
    selected: &[usize],
    annotations: bool,
    renumber: bool,
    temp: &mut tempfile::NamedTempFile,
    monitor: &dyn Fn(Option<(usize, usize)>) -> Result<()>,
) -> Result<()> {
    let cancel = || monitor(None);
    let b = pdfium.bindings();
    let prefix = s.original_layer.prefix();
    let mut by_page = BTreeMap::<usize, Vec<&LocalMark>>::new();
    if annotations {
        for m in &s.marks {
            ensure!(m.annotation.page < s.pages.len(), "映射标注页码越界");
            by_page.entry(m.annotation.page).or_default().push(m);
        }
    }
    if let Some(rule) = s.header_footer.rule() {
        rule.validate(s.pages.len())?;
    }
    let mode = s.header_footer.selection(s.pages.len(), selected, renumber);
    let plan = |at: usize| header::Plan {
        mode: &mode,
        i: at,
        n: selected.len(),
        size: s.pages[selected[at]].size(),
    };
    let mut extra = std::collections::BTreeSet::new();
    for at in 0..selected.len() {
        cancel()?;
        extra.extend(plan(at).chars()?);
    }
    let mut checks = BTreeMap::new();
    let mut rotations = BTreeMap::new();
    {
        let doc = pages::arrange(pdfium, path, s, selected, &cancel)?;
        let raw = doc_handle(&doc);
        let mut fonts = font::Fonts::new(
            b,
            raw,
            selected
                .iter()
                .filter_map(|&i| s.changes.get(&s.pages[i].id)),
            extra,
        );
        for (at, &i) in selected.iter().enumerate() {
            monitor(Some((at + 1, selected.len())))?;
            let slot = &s.pages[i];
            let marks = by_page.get(&i).map(Vec::as_slice).unwrap_or_default();
            let changes = s.changes.get(&slot.id);
            let mirror = has_layer(s, slot)? || !marks.is_empty();
            if mode == HeaderFooter::Keep
                && !mirror
                && changes.is_none()
                && slot.turn == Rotation::R0
            {
                continue;
            }
            let page = doc.pages().get(at.try_into()?)?;
            if changes.is_some() || mode != HeaderFooter::Keep {
                checks.insert(
                    at,
                    apply::apply(
                        raw,
                        &page,
                        slot.id,
                        changes.unwrap_or(&PageChanges::default()),
                        slot.turn,
                        plan(at),
                        &mut fonts,
                    )
                    .with_context(|| format!("第 {} 页改字失败", i + 1))?,
                );
            } else {
                rotate(&page, slot.turn)?;
            }
            if slot.turn != Rotation::R0 {
                rotations.insert(at, page.rotation()?);
            }
            if mirror {
                save::replace_marks(b, b.get_handle_from_page(&page), &prefix, marks)?;
            }
        }
        cancel()?;
        const FPDF_SUBSET_NEW_FONTS: u32 = 1 << 3;
        save::write_document(b, raw, temp.as_file_mut(), FPDF_SUBSET_NEW_FONTS)?;
    }
    temp.as_file().sync_all()?;
    cancel()?;
    let doc = pdfium
        .load_pdf_from_file(temp.path(), None)
        .context("重开临时 PDF 失败")?;
    ensure!(
        doc.pages().len() as usize == selected.len(),
        "回读页数不一致"
    );
    for (at, &i) in selected.iter().enumerate() {
        cancel()?;
        let slot = &s.pages[i];
        let size = slot.size();
        let actual = doc.pages().page_size(at.try_into()?)?;
        ensure!(
            (size.width - actual.width().value as f64).abs() < 0.05
                && (size.height - actual.height().value as f64).abs() < 0.05,
            "第 {} 页尺寸或方向不一致",
            i + 1
        );
        let mirror = has_layer(s, slot)? || by_page.contains_key(&i);
        if mirror
            || checks.contains_key(&at)
            || slot.turn != Rotation::R0
            || !matches!(slot.source,PageSource::Original{index} if index==at)
        {
            let page = doc.pages().get(at.try_into()?)?;
            if let Some(&expected) = rotations.get(&at) {
                ensure!(
                    page.rotation()? == expected,
                    "第 {} 页旋转回读不一致",
                    i + 1
                );
            }
            if let Some(c) = checks.get(&at) {
                c.verify(&page)
                    .with_context(|| format!("第 {} 页回读失败", i + 1))?;
            }
            if mirror {
                save::verify_marks(
                    &page,
                    at,
                    &prefix,
                    by_page.get(&i).map(Vec::as_slice).unwrap_or_default(),
                )?;
            }
        }
        pages::check_asset(s.source(slot)?)?;
    }
    Ok(())
}

pub(crate) fn commit(
    pdfium: &Pdfium,
    path: &Path,
    s: &EditSnapshot,
    copy: Option<(&Path, SaveTargetExpectation)>,
) -> Result<save::Stamp> {
    let (target, baseline) = save::target_for(path, copy, s.source_stamp)?;
    let mut temp = save::stage(target)?;
    let selected: Vec<_> = (0..s.pages.len()).collect();
    stage_pdf(pdfium, path, s, &selected, true, false, &mut temp, &|_| {
        Ok(())
    })?;
    save::publish(
        temp.into_temp_path(),
        path,
        target,
        baseline,
        s.source_stamp,
    )
}
