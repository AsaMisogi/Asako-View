//! 先校验全部锚点，再尝试原对象改字。失败与删除统一倒序移除，按原绘制层级回填。
use super::*;
use std::collections::{BTreeSet, HashMap};

pub(super) struct Check {
    count: i32,
    expected: Vec<(usize, String, Option<u64>)>,
    headers: Vec<header::Item>,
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
            header::verify(&self.headers, &header::scan(b, p, true)?)?;
            if self.expected.is_empty() {
                return Ok(());
            }
            let text = probe::Text::new(b, p)?;
            for (index, expected, id) in &self.expected {
                let obj = b.FPDFPage_GetObject(p, *index as i32);
                ensure!(
                    !obj.is_null()
                        && b.FPDFPageObj_GetType(obj) as u32 == FPDF_PAGEOBJ_TEXT
                        && text.literal(obj)? == *expected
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
    header: Option<&'a HeaderStamp>,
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
            header,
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
                if let Some(stamp) = header {
                    let mark = b.FPDFPageObj_AddMark(obj, header::TAG);
                    ensure!(
                        !mark.is_null()
                            && b.FPDFPageObjMark_SetStringParam(
                                self.doc,
                                obj,
                                mark,
                                "Rule",
                                &stamp.encode()?
                            ) != 0,
                        "写入页眉和页脚规则失败"
                    );
                }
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
                // 受管字由独立的强类型检查核对，不混入普通 BoxID 校验。
                if header.is_none() {
                    self.expected.insert(obj, (line.into(), id));
                }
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
    turn: Rotation,
    plan: header::Plan<'_>,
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
    // 在原对象表上同时收集受管对象和正文锚点；任何一个不合法，都不能提前删除。
    // 待移除对象只需读取标记，避免每个预览瓦片都构建一次整页 TextPage。
    let old = header::scan(b, p, matches!(plan.mode, HeaderFooter::Keep))?;
    if old.is_empty() && plan.content().is_none() && changes == &PageChanges::default() {
        // 非参与页也要核对成品中标记数为零，但无需再走正文重建和二次扫描。
        rotate(page, turn)?;
        return Ok(Check {
            count: unsafe { b.FPDFPage_CountObjects(p) },
            expected: vec![],
            headers: vec![],
        });
    }
    if !matches!(plan.mode, HeaderFooter::Keep) {
        removed.extend(old.iter().map(|o| o.index));
    }
    let mut claimed = removed.clone();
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
        let need_boxes = !old.is_empty()
            || plan.content().is_some()
            || !changes.boxes.is_empty()
            || !changes.deleted_boxes.is_empty();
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
        // 在第一次原位改字前，先在未修改的对象表上验证所有普通锚点并冻结索引。
        let mut indices = vec![];
        for change in &changes.replacements {
            let a = &change.anchor;
            ensure!(
                a.page_id == id && !change.text.contains('\0'),
                "替换文本或页码无效"
            );
            indices.push(match change.mode {
                PdfReplaceMode::AutoSmart => claim(a)?,
                PdfReplaceMode::OverlayCover { .. } => count as usize,
            });
        }
        for (change, at) in changes.replacements.iter().zip(indices) {
            let a = &change.anchor;
            let mut run = Run {
                rect: a.rect,
                style: &change.style,
                text: &change.text,
                id: None,
                matrix: None,
                fill: None,
                header: None,
            };
            match change.mode {
                PdfReplaceMode::OverlayCover { fill_rgba } => {
                    run.fill = Some(fill_rgba);
                }
                PdfReplaceMode::AutoSmart => {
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
                    header: None,
                },
            ));
        }
        // 只改页眉时也记录原有 AsakoText 的身份与内容，避免重生成内容流时悄悄丢框。
        if !existing.is_empty() {
            let text = probe::Text::new(b, p)?;
            for (id, indices) in existing {
                for index in indices {
                    if removed.contains(&index) {
                        continue;
                    }
                    let o = b.FPDFPage_GetObject(p, index as i32);
                    w.expected.entry(o).or_insert((text.literal(o)?, Some(id)));
                }
            }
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
        // 正文按原坐标写好，再叠加编辑旋转。此后只使用最终 CropBox 与最终 /Rotate。
        rotate(page, turn)?;
        w.space = Space::new(b, p)?;
        if let Some((rule, num)) = plan.content() {
            let style = rule.style();
            let lines = rule.layout(plan.size, num, |slot, line| {
                fonts
                    .line(&style, line)
                    .map(|(_, width)| width)
                    .map_err(|err| {
                        let glyphs = err
                            .to_string()
                            .strip_prefix("字体缺字：")
                            .unwrap_or(&style.family)
                            .to_owned();
                        err.context(HeaderFontIssue {
                            page: plan.i + 1,
                            slot: slot + 1,
                            glyphs,
                        })
                    })
            })?;
            for line in lines {
                let mut spec = rule.clone();
                spec.fixed = Default::default();
                let stamp = HeaderStamp {
                    version: 1,
                    output_pages: plan.n,
                    slot: line.slot,
                    rule: spec,
                    number: num,
                    fixed: !rule.fixed.is_empty(),
                };
                let at = b.FPDFPage_CountObjects(p) as usize;
                w.draw(
                    fonts,
                    at,
                    Run {
                        rect: TextRect {
                            x: line.x,
                            y: line.baseline - f64::from(rule.pt),
                            width: line.width,
                            height: f64::from(rule.pt),
                        },
                        style: &style,
                        text: &line.text,
                        id: None,
                        matrix: None,
                        fill: None,
                        header: Some(&stamp),
                    },
                )?;
            }
        }
        if changes != &PageChanges::default() || !removed.is_empty() || plan.content().is_some() {
            ensure!(b.FPDFPage_GenerateContent(p) != 0, "生成页面内容失败");
        }
        let headers = header::scan(b, p, true)?;
        if matches!(plan.mode, HeaderFooter::Keep) {
            // 普通文字的插删可改变绝对对象索引，不能改变既有受管字、矩阵或规则。
            let mut old = old;
            for (before, after) in old.iter_mut().zip(&headers) {
                before.index = after.index;
            }
            header::verify(&old, &headers)?;
        } else {
            let slots = plan.content().map_or(0, |(rule, _)| {
                rule.slots.iter().filter(|s| !s.is_empty()).count()
            });
            ensure!(headers.len() == slots, "受管页眉或页脚数量不正确");
            if let Some((rule, num)) = plan.content() {
                // 除了成品对事务页的复核，还要对照用户的输入，避免两次读到同一个错误结果。
                let mut spec = rule.clone();
                spec.fixed = Default::default();
                for (item, slot) in headers
                    .iter()
                    .zip((0..6).filter(|&i| !rule.slots[i].is_empty()))
                {
                    let stamp = &item.stamp;
                    ensure!(
                        stamp.slot == slot
                            && stamp.rule == spec
                            && stamp.number == num
                            && stamp.fixed == !rule.fixed.is_empty()
                            && stamp.output_pages == plan.n
                            && item.text == rule.expand(&rule.slots[slot], num)?
                            && item
                                .rgba
                                .iter()
                                .zip(rule.rgba)
                                .all(|(a, b)| a.abs_diff(b) <= 1),
                        "页眉或页脚文字、规则或颜色回读异常"
                    );
                }
            }
        }
        let count = b.FPDFPage_CountObjects(p);
        let mut expected = vec![];
        // 跳过没有文本变动的空白页，不为整书的空范围加载 TextPage。
        let text = (!w.expected.is_empty())
            .then(|| probe::Text::new(b, p))
            .transpose()?;
        for i in 0..count {
            let o = b.FPDFPage_GetObject(p, i);
            if let Some((s, tag)) = w.expected.remove(&o) {
                ensure!(
                    text.as_ref().unwrap().literal(o)? == s,
                    "真字体回读不一致，已停止写入"
                );
                expected.push((i as usize, s, tag));
            }
        }
        ensure!(w.expected.is_empty(), "新文字对象未插入");
        Ok(Check {
            count,
            expected,
            headers,
        })
    }
}
