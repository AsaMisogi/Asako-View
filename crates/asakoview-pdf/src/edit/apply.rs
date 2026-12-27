//! 先校验全部锚点，再尝试原对象改字。失败与删除统一倒序移除，按原绘制层级回填。
use super::*;
use std::collections::{BTreeSet, HashMap};

pub(super) struct Check {
    count: i32,
    expected: Vec<(usize, String, Option<u64>)>,
}
impl Check {
    pub fn verify(&self, page: &PdfPage<'_>) -> Result<()> {
        let b = page.bindings();
        let p = b.get_handle_from_page(page);
        // SAFETY: 只在独立打开的成品页上取对象，绝不复用写事务的 TextPage。
        unsafe {
            ensure!(
                b.FPDFPage_CountObjects(p) == self.count,
                "保存后对象数量改变"
            );
            if self.expected.is_empty() {
                return Ok(());
            }
            let text = probe::Text::new(b, p)?;
            for (index, expected, id) in &self.expected {
                let obj = b.FPDFPage_GetObject(p, *index as i32);
                ensure!(
                    !obj.is_null()
                        && b.FPDFPageObj_GetType(obj) as u32 == FPDF_PAGEOBJ_TEXT
                        && text.object(obj)? == *expected
                        && probe::box_id(b, obj) == *id,
                    "保存后第 {} 个文字对象或 BoxID 回读不一致",
                    index + 1
                );
            }
        }
        Ok(())
    }
}

struct Run<'a> {
    rect: TextRect,
    style: &'a PdfTextStyle,
    text: &'a str,
    id: Option<u64>,
    /// 原字基线的 PDF 矩阵，新增文字或显式覆盖时使用显示坐标。
    matrix: Option<[f32; 6]>,
    fill: Option<[u8; 4]>,
}
struct Writer<'a> {
    b: &'a dyn PdfiumLibraryBindings,
    doc: FPDF_DOCUMENT,
    p: FPDF_PAGE,
    space: Space,
    expected: HashMap<FPDF_PAGEOBJECT, (String, Option<u64>)>,
}
impl Writer<'_> {
    fn color(&self, o: FPDF_PAGEOBJECT, [r, g, b, a]: [u8; 4]) -> Result<()> {
        ensure!(
            unsafe {
                self.b
                    .FPDFPageObj_SetFillColor(o, r.into(), g.into(), b.into(), a.into())
            } != 0,
            "设置颜色失败"
        );
        Ok(())
    }
    fn insert(&self, obj: FPDF_PAGEOBJECT, at: usize) -> Result<()> {
        // 调用后所有权交给 PDFium；插入前失败的对象由调用方释放。
        ensure!(
            unsafe { self.b.FPDFPage_InsertObjectAtIndex(self.p, obj, at) } != 0,
            "页面对象插入失败"
        );
        Ok(())
    }
    fn draw(&mut self, fonts: &mut font::Fonts<'_>, at: usize, run: Run<'_>) -> Result<usize> {
        let Run {
            rect:
                TextRect {
                    x,
                    y,
                    width,
                    height,
                },
            text,
            style,
            id,
            matrix,
            fill,
        } = run;
        let b = self.b;
        let point = |x, y| self.space.point(x, y);
        let (q, r) = (point(x, y), point(x + width, y + height));
        let pt = style.size_pt;
        ensure!(
            [q.x, q.y, r.x, r.y, pt].iter().all(|v| v.is_finite())
                && width > 0.
                && height > 0.
                && pt > 0.,
            "文本框尺寸或字号无效"
        );
        let mut inserted = 0;
        // SAFETY: 所有创建后的游离对象先设析构守卫；成功转交页面后不再 Destroy。
        unsafe {
            if let Some(fill) = fill {
                let mask = b.FPDFPageObj_CreateNewRect(
                    q.x.min(r.x),
                    q.y.min(r.y),
                    (q.x - r.x).abs(),
                    (q.y - r.y).abs(),
                );
                ensure!(!mask.is_null(), "创建遮罩失败");
                let guard = Close(|| b.FPDFPageObj_Destroy(mask));
                self.color(mask, fill)?;
                ensure!(b.FPDFPath_SetDrawMode(mask, 2, 0) != 0, "遮罩填充失败");
                std::mem::forget(guard);
                self.insert(mask, at)?;
                inserted += 1;
            }
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            ensure!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "正文含控制字符"
            );
            let n = text.split('\n').count();
            ensure!(
                n <= 65536 && !text.trim().is_empty(),
                "空文本请使用删除操作"
            );
            for (row, line) in text.split('\n').enumerate() {
                if line.is_empty() {
                    continue;
                }
                let (font, advance) = fonts.line(style, line)?;
                let obj = b.FPDFPageObj_CreateTextObj(self.doc, font.handle, pt);
                ensure!(!obj.is_null(), "创建文字对象失败");
                let guard = Close(|| b.FPDFPageObj_Destroy(obj));
                font.set(b, obj, line)?;
                self.color(obj, style.rgba)?;
                let dx = match style.align {
                    PdfTextAlign::Left => 0.,
                    PdfTextAlign::Center => (width - advance) / 2.,
                    PdfTextAlign::Right => width - advance,
                };
                let dy = row as f64 * pt as f64 * 1.25;
                let transform = if let Some([a, b, c, d, e, f]) = matrix {
                    let scale = c.hypot(d);
                    ensure!(scale > 0., "原字矩阵无效");
                    let (a, b, c, d) = (a / scale, b / scale, c / scale, d / scale);
                    FS_MATRIX {
                        a,
                        b,
                        c,
                        d,
                        e: e + a * dx as f32 - c * dy as f32,
                        f: f + b * dx as f32 - d * dy as f32,
                    }
                } else {
                    let t = point(x + dx, y + f64::from(pt) + dy);
                    let (a, b) = match self.space.rot {
                        1 => (0., 1.),
                        2 => (-1., 0.),
                        3 => (0., -1.),
                        _ => (1., 0.),
                    };
                    FS_MATRIX {
                        a,
                        b,
                        c: -b,
                        d: a,
                        e: t.x,
                        f: t.y,
                    }
                };
                ensure!(
                    b.FPDFPageObj_SetMatrix(obj, &transform) != 0,
                    "文字定位失败"
                );
                if let Some(id) = id {
                    let mark = b.FPDFPageObj_AddMark(obj, "AsakoText");
                    ensure!(!mark.is_null(), "添加文本框标签失败");
                    // 以原生 PDF 点保存两角；重开后即便 /Rotate 变了也能还原框。
                    let frame = format!(
                        "{} {} {} {} {} {} {}",
                        q.x, q.y, r.x, r.y, style.align as u8, row, n
                    );
                    for (k, v) in [("BoxID", id.to_string()), ("Frame", frame)] {
                        ensure!(
                            b.FPDFPageObjMark_SetStringParam(self.doc, obj, mark, k, &v) != 0,
                            "写入文本框属性失败"
                        );
                    }
                }
                std::mem::forget(guard);
                self.insert(obj, at + inserted)?;
                self.expected.insert(obj, (line.into(), id));
                inserted += 1;
            }
        }
        Ok(inserted)
    }
}

pub(super) fn apply(
    doc: FPDF_DOCUMENT,
    page: &PdfPage<'_>,
    id: PageId,
    changes: &PageChanges,
    fonts: &mut font::Fonts<'_>,
) -> Result<Check> {
    let b = page.bindings();
    let p = b.get_handle_from_page(page);
    let mut w = Writer {
        b,
        doc,
        p,
        space: Space::new(b, p)?,
        expected: HashMap::new(),
    };
    let mut removed = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    let mut runs = vec![];
    let mut box_ids = BTreeSet::new();
    let mut existing = HashMap::<u64, Vec<usize>>::new();
    let probe = if !changes.deletions.is_empty()
        || changes
            .replacements
            .iter()
            .any(|r| r.mode == PdfReplaceMode::AutoSmart)
    {
        Some(probe::scan(page, id)?)
    } else {
        None
    };
    // SAFETY: 所有索引均在未变更的事务页上确认。先关闭每个回读页，再统一移除并销毁对象。
    unsafe {
        let count = b.FPDFPage_CountObjects(p);
        ensure!(count >= 0, "读取页面对象失败");
        let need_boxes = !changes.boxes.is_empty() || !changes.deleted_boxes.is_empty();
        for i in 0..if need_boxes { count } else { 0 } {
            let o = b.FPDFPage_GetObject(p, i);
            if !o.is_null()
                && b.FPDFPageObj_GetType(o) as u32 == FPDF_PAGEOBJ_TEXT
                && let Some(id) = probe::box_id(b, o)
            {
                existing.entry(id).or_default().push(i as usize);
            }
        }
        for key in changes
            .deleted_boxes
            .iter()
            .copied()
            .chain(changes.boxes.iter().map(|bx| bx.box_id))
        {
            ensure!(box_ids.insert(key), "文本框 ID 重复");
            if let Some(old) = existing.get(&key) {
                claimed.extend(old);
                removed.extend(old.iter().copied());
            } else {
                ensure!(!changes.deleted_boxes.contains(&key), "待删除文本框不存在")
            }
        }
        let mut claim = |a: &ObjectAnchor| -> Result<usize> {
            ensure!(
                a.page_id == id
                    && probe
                        .as_ref()
                        .is_some_and(|s| s.lines.iter().any(|l| l.editable && l.anchor == *a)),
                "文字锚点过期或不能安全修改，请重新探测或明确选择覆盖"
            );
            ensure!(
                a.object_indices.iter().all(|&i| claimed.insert(i)),
                "同一对象不能重复编辑"
            );
            a.object_indices.first().copied().context("找不到文字对象")
        };
        for a in &changes.deletions {
            claim(a)?;
            removed.extend(a.object_indices.iter().copied());
        }
        for change in &changes.replacements {
            let a = &change.anchor;
            ensure!(
                a.page_id == id && !change.text.contains('\0'),
                "替换文本或页码无效"
            );
            let mut run = Run {
                rect: a.rect,
                style: &change.style,
                text: &change.text,
                id: None,
                matrix: None,
                fill: None,
            };
            let at = match change.mode {
                PdfReplaceMode::OverlayCover { fill_rgba } => {
                    run.fill = Some(fill_rgba);
                    count as usize
                }
                PdfReplaceMode::AutoSmart => {
                    let at = claim(a)?;
                    let o = b.FPDFPage_GetObject(p, at as _);
                    ensure!(!o.is_null(), "文字对象已失效");
                    if a.object_indices.len() == 1
                        && change.style == a.style
                        && !change.text.is_empty()
                        && !change.text.contains(['\r', '\n'])
                        && b.FPDFText_SetText_str(o, &change.text) != 0
                        && b.FPDFPage_GenerateContent(p) != 0
                    {
                        // Helvetica 写入中文也会返回 1。新的 TextPage 精确回读才算成功。
                        let valid = probe::Text::new(b, p)?
                            .object(o)
                            .is_ok_and(|s| s == change.text);
                        if valid {
                            w.expected.insert(o, (change.text.clone(), a.box_id));
                            continue;
                        }
                    }
                    removed.extend(a.object_indices.iter().copied());
                    run.matrix = Some(a.matrix);
                    run.id = a.box_id;
                    at
                }
            };
            runs.push((at, run));
        }
        for bx in &changes.boxes {
            ensure!(bx.page_id == id, "文本框归属页错误");
            let at = existing.get(&bx.box_id).map_or(count as usize, |v| v[0]);
            runs.push((
                at,
                Run {
                    rect: bx.rect,
                    style: &bx.style,
                    text: &bx.text,
                    id: Some(bx.box_id),
                    matrix: None,
                    fill: None,
                },
            ));
        }
        for &i in removed.iter().rev() {
            let obj = b.FPDFPage_GetObject(p, i as i32);
            ensure!(
                !obj.is_null() && b.FPDFPage_RemoveObject(p, obj) != 0,
                "移除旧文字失败"
            );
            b.FPDFPageObj_Destroy(obj);
        }
        let removed: Vec<_> = removed.into_iter().collect();
        runs.sort_by_key(|r| r.0);
        let mut inserted = 0;
        for (at, run) in runs {
            let index = at - removed.partition_point(|&i| i < at) + inserted;
            inserted += w.draw(fonts, index, run)?;
        }
        ensure!(b.FPDFPage_GenerateContent(p) != 0, "生成页面内容失败");
        let count = b.FPDFPage_CountObjects(p);
        let mut expected = vec![];
        let text = probe::Text::new(b, p)?;
        for i in 0..count {
            let o = b.FPDFPage_GetObject(p, i);
            if let Some((s, tag)) = w.expected.remove(&o) {
                ensure!(text.object(o)? == s, "真字体回读不一致，已停止写入");
                expected.push((i as usize, s, tag));
            }
        }
        ensure!(w.expected.is_empty(), "新文字对象未插入");
        Ok(Check { count, expected })
    }
}
