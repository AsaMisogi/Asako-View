//! 保存与导出分流。导出是只读快照；只有原件收到 Committed 才推进保存点。
//! 页面范围在 UI 采用 1 起闭区间，交给引擎时统一换成 0 起。
use super::*;
use PdfExportFormat::*;
use std::ops::RangeInclusive;

pub(super) fn formats() -> [(PdfExportFormat, &'static str, &'static str); 7] {
    [
        (Pdf, "PDF", "pdf"),
        (Png, "PNG", "png"),
        (Jpeg, "JPEG", "jpg"),
        (Webp, "WebP", "webp"),
        (Txt, "TXT", "txt"),
        (Markdown, "Markdown", "md"),
        (Docx, "Word", "docx"),
    ]
}
pub(crate) fn ranges(input: &str, count: usize) -> Option<Vec<RangeInclusive<usize>>> {
    parse_ranges(input, count, true)
}
pub(super) fn parse_ranges(
    input: &str,
    count: usize,
    unique: bool,
) -> Option<Vec<RangeInclusive<usize>>> {
    let mut ranges = vec![];
    if input.trim().is_empty() {
        return Some(ranges);
    }
    let mut used = HashSet::new();
    for part in input.split([',', '，']) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let first = a.trim().parse::<usize>().ok()?;
        let last = b.trim().parse::<usize>().ok()?;
        if first == 0
            || last < first
            || last > count
            || unique && !(first..=last).all(|i| used.insert(i))
        {
            return None;
        }
        ranges.push(first - 1..=last - 1);
    }
    Some(ranges)
}
fn stamp(path: &Path) -> anyhow::Result<storage::Version> {
    storage::version(path)?.ok_or_else(|| anyhow::anyhow!(tr("文件不存在或无法读取")))
}
impl WorkspaceWindow {
    pub(super) fn import_pdf_pages(
        &mut self,
        book: DocumentId,
        image: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !image && session(cx, book).scanning.is_some() {
            return self.notify(tr("正在检查已有页眉和页脚…"), cx);
        }
        let has_headers = session(cx, book).snapshot.header_footer != HeaderFooter::Keep;
        let anchor =
            session(cx, book).snapshot.pages[doc(cx, self.nav.reading().unwrap()).current()].id;
        let revision_at_pick = session(cx, book).revision;
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("插入页面").into()),
        });
        let engine = app(cx).engine.clone().unwrap();
        cx.spawn_in(w, async move |this, cx| {
            let result = async {
                let Some(path) = rx.await??.and_then(|v| v.into_iter().next()) else {
                    return Ok::<_, anyhow::Error>((vec![], None));
                };
                let (slots, rule) = cx
                    .background_spawn(async move {
                        let mut rule = None;
                        let source_stamp = stamp(&path)?;
                        let mut out = vec![];
                        if image {
                            let (width, height) = image::image_dimensions(&path)?;
                            anyhow::ensure!(
                                width > 0
                                    && height > 0
                                    && u64::from(width) * u64::from(height) <= 32 * 1024 * 1024,
                                tr("图片尺寸超限")
                            );
                            let mut slot = PageSlot::blank(
                                PageId(revision() + (1 << 40)),
                                PageMetrics {
                                    width: width as f64 * 0.75,
                                    height: height as f64 * 0.75,
                                },
                            );
                            slot.source = PageSource::ImportedImage { path, source_stamp };
                            out.push(slot);
                        } else {
                            let meta = engine
                                .open_layer_background(path.clone(), None)
                                .recv()
                                .await??;
                            // 先完整探测外部来源，不能把跳过首页误认为没有规则。无论结果如何都释放探测文档。
                            let found = engine.headers(meta.id, source_stamp).recv().await;
                            drop(engine.close(meta.id));
                            rule = found??;
                            for (page_index, size) in meta.pages.into_iter().enumerate() {
                                let mut slot =
                                    PageSlot::blank(PageId(revision() + (1 << 40)), size);
                                slot.source = PageSource::ImportedPdf {
                                    path: path.clone(),
                                    page_index,
                                    source_stamp,
                                };
                                out.push(slot);
                            }
                        }
                        Ok::<_, anyhow::Error>((out, rule))
                    })
                    .await?;
                if rule.is_some() && has_headers {
                    let answer = cx
                        .update(|w, cx| {
                            w.prompt(
                                gpui::PromptLevel::Warning,
                                tr("导入页已有页眉和页脚"),
                                Some(tr("导入后将按当前文档的规则替换或移除这些内容。")),
                                &[tr("取消"), tr("继续导入")],
                                cx,
                            )
                        })?
                        .await?;
                    if answer != 1 {
                        return Ok((vec![], None));
                    }
                }
                Ok((slots, rule))
            }
            .await;
            let _ = this.update_in(cx, |v, _, cx| {
                if v.editing_pdf(cx) != Some(book)
                    || session(cx, book).busy()
                    || v.closing.is_some()
                {
                    return;
                }
                if session(cx, book).revision != revision_at_pick {
                    return v.notify(tr("文档已修改，请重新选择要插入的文件"), cx);
                }
                match result {
                    Ok((slots, rule)) if !slots.is_empty() => {
                        if let Some(i) = session(cx, book).page(anchor) {
                            edit(cx, v.nav.reading().unwrap()).jump(i);
                            v.pages_pdf(book, Action::Import(image), slots, rule, cx)
                        }
                    }
                    Ok(_) => {}
                    Err(err) => v.notify(save::failure(&err), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn export_pdf(&mut self, book: DocumentId, cx: &mut Context<Self>) {
        let e = session(cx, book);
        if e.scanning.is_some() {
            return self.notify(tr("正在检查已有页眉和页脚…"), cx);
        }
        let total = e.snapshot.pages.len();
        let Some(pages) = ranges(&self.field.value, total) else {
            return self.notify(tr("页码超出范围或重复，请输入如 1-3,5"), cx);
        };
        let mut opts = e.options.clone();
        opts.ranges = pages;
        let count = if opts.ranges.is_empty() {
            total
        } else {
            opts.ranges.iter().map(|r| r.end() - r.start() + 1).sum()
        };
        let multi = count > 1 && matches!(opts.format, Png | Jpeg | Webp);
        let (_, _, ext) = formats().into_iter().find(|v| v.0 == opts.format).unwrap();
        let source = e.original.path.clone();
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let name = format!(
            "{stem}{}{}",
            tr(" - 副本"),
            if multi {
                String::new()
            } else {
                format!(".{ext}")
            }
        );
        let picker = cx.prompt_for_new_path(source.parent().unwrap_or(Path::new(".")), Some(&name));
        let snapshot = e.snapshot.clone();
        let engine = app(cx).engine.clone().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let e = session_mut(cx, book);
        e.options.ranges.clone_from(&opts.ranges);
        e.exporting = Some(cancel.clone());
        e.page_range.clone_from(&self.field.value);

        self.modal = Modal::None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                let Some(mut path) = picker.await?? else {
                    return Ok::<_, anyhow::Error>(None);
                };
                if !multi {
                    if path.extension().is_none() {
                        path.set_extension(ext);
                    }
                    anyhow::ensure!(
                        path.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)
                            || ext == "jpg" && x.eq_ignore_ascii_case("jpeg")),
                        tr("文件扩展名与导出格式不符")
                    );
                }
                opts.output = path.clone();
                engine
                    .export(snapshot, opts, cancel.clone())
                    .recv()
                    .await??;
                Ok(Some(path))
            }
            .await;
            cx.update(|cx| {
                if let Some(e) = state(cx).notes.edits.get_mut(&book) {
                    e.exporting = None;
                }
                cx.refresh_windows();
            });
            let _ = this.update(cx, |v, cx| match result {
                Ok(Some(path)) => v.notify(trf!("已导出：{}", path.display()), cx),
                Ok(None) => {}
                Err(_) if cancel.load(Ordering::Relaxed) => v.notify(tr("已取消导出"), cx),
                Err(err) => v.notify(save::failure(&err), cx),
            });
        })
        .detach();
    }

    pub fn commit_pdf_edit(&mut self, book: DocumentId, w: &Window, cx: &mut Context<Self>) {
        if session(cx, book).scanning.is_some() {
            return self.save_error(tr("正在检查已有页眉和页脚…"), cx);
        }
        if session(cx, book).busy() {
            return;
        }
        if session(cx, book)
            .active
            .as_ref()
            .is_some_and(Active::composing)
        {
            return self.save_error(tr("请先确认输入法候选词"), cx);
        }
        accept(book, false, cx);
        let e = session(cx, book);
        let path = e.original.path.clone();
        let key = file_key(&path);
        let mut snapshot = e.snapshot.clone();
        // 只改普通文字时不重嵌原有页眉字体，保留 PDF 既有资源。真正改变页序或方向则必须重算。
        if e.source_rule.is_some()
            && snapshot.header_footer.rule() == e.source_rule.as_deref()
            && e.original.pages.len() == snapshot.pages.len()
            && snapshot.pages.iter().enumerate().all(|(i, p)| {
                p.turn == Rotation::R0 && matches!(p.source,PageSource::Original{index} if index==i)
            })
        {
            Arc::make_mut(&mut snapshot).header_footer = HeaderFooter::Keep;
        }
        let a = state(cx);
        if !a.writing.insert(key.clone()) {
            return self.save_error(tr("正在保存这本书"), cx);
        }
        a.notes.saving.insert(path.clone());
        let e = a.notes.edits.get_mut(&book).unwrap();
        e.saving = true;
        e.probing = None;
        let engine = a.engine.clone().unwrap();
        let rx = engine.save_edits_with_target(snapshot.clone(), None);
        let window = w.window_handle();
        cx.refresh_windows();
        cx.spawn(async move |this, cx| {
            let receipt = rx.recv().await.map_err(anyhow::Error::from).and_then(|r| r);
            // 已替换但重开失败绝不能重播。只尝试独立重开；成功则原子迁移所有视图。
            let result = match receipt {
                Ok(CommitReceipt::Committed { metadata, stamp }) => Ok((Some(metadata), stamp)),
                Ok(CommitReceipt::CommittedNeedsRecovery { path, stamp, .. }) => {
                    let mut meta = engine
                        .open_layer(path.clone(), Some(snapshot.committed_layer()))
                        .recv()
                        .await
                        .ok()
                        .and_then(Result::ok);
                    if storage::version(&path).ok().flatten() != Some(stamp)
                        && let Some(stale) = meta.take()
                    {
                        drop(engine.close(stale.id));
                    }
                    Ok((meta, stamp))
                }
                Ok(CommitReceipt::NotCommitted { error }) | Err(error) => Err(error),
            };
            let done = cx.update(|cx| {
                let a = state(cx);
                a.writing.remove(&key);
                a.notes.saving.remove(&path);
                let Some(e) = a.notes.edits.get_mut(&book) else {
                    return Err(tr("文档已关闭").to_owned());
                };
                e.saving = false;
                let (meta, stamp) = result.map_err(|err| save::failure(&err))?;
                let failed = meta.is_none();
                let turns = std::mem::take(&mut e.turns);
                let meta = Arc::new(meta.unwrap_or_else(|| {
                    (*a.sessions
                        .values()
                        .filter_map(TabEntry::pdf)
                        .find(|s| s.meta.id == book)
                        .unwrap()
                        .meta)
                        .clone()
                }));
                let next = meta.id;
                let side = a.notes.edited(&meta, &snapshot);
                a.notes.edits.remove(&book);
                if failed {
                    a.notes.reopen.insert(book);
                } else {
                    let mut fresh = PdfEditSession::new(meta.clone(), stamp, &a.notes);
                    fresh.turns = turns;
                    a.notes.edits.insert(next, fresh);
                }
                for s in a
                    .sessions
                    .values_mut()
                    .filter_map(TabEntry::pdf_mut)
                    .filter(|s| s.meta.id == book)
                {
                    s.invalidate_content();
                    s.meta = meta.clone();
                    s.jumps = Default::default();
                    s.layout_revision += 1;
                    s.ruler = Default::default();
                    s.source = Default::default();
                    s.search = Default::default();
                    s.search_generation += 1;
                    s.error = None;
                }
                if failed || next != book {
                    drop(engine.close(book));
                }
                if !failed
                    && let Some(id) = a
                        .sessions
                        .iter()
                        .find_map(|(&i, t)| t.pdf().filter(|s| s.meta.id == next).map(|_| i))
                {
                    let s = a.sessions[&id].pdf().unwrap();
                    let b = Bookmark::capture(&path, s.current(), &s.layout, &s.view);
                    a.config.bookmarks.retain(|b| b.path != path);
                    a.config.bookmarks.push(b);
                    a.save();
                }
                let removed = a.cache.lru.remove_where(|k| k.0.document == book);
                a.cache.dirty = true;
                release(removed, None, cx);
                if failed {
                    return Err(tr("PDF 已写入，请关闭后重新打开").into());
                }
                discover_headers(next, cx);
                side.map_err(|e| trf!("PDF 已写入，本地状态保存失败：{e}", [e]))?;
                Ok(next)
            });
            cx.update(|cx| cx.refresh_windows());
            let _ = window.update(cx, |_, w, cx| {
                this.update(cx, |v, cx| match done {
                    Err(err) => v.save_error(err, cx),
                    Ok(next) => {
                        v.notify(tr("已保存到 PDF"), cx);
                        if let Some(id) = v
                            .nav
                            .reading()
                            .filter(|&i| tab(cx, i).pdf().is_some_and(|s| s.meta.id == next))
                        {
                            v.hook(id, asakoview_plugin::Hook::SaveDocument, w, cx);
                        }
                        v.resume_pdf_close(book, next, w, cx);
                    }
                })
            });
        })
        .detach();
    }
}
#[test]
fn export_ranges_are_one_based_and_ordered() {
    assert_eq!(ranges("1-3,5", 5).unwrap(), [0..=2, 4..=4]);
    assert_eq!(ranges("5,1-3", 5).unwrap(), [4..=4, 0..=2]);
    assert!(ranges("1-3,3", 5).is_none() && ranges("0", 5).is_none() && ranges("1-6", 5).is_none());
}
