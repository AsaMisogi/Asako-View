//! 队列交互。选择某行只更换预览，不改变导出范围；只有添加、移除和重选改变队列。
use super::*;
use batch::Item;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Page(bool),
    Remove(Option<usize>),
    Check(usize, bool),
    Select(Option<bool>),
    Reselect,
    Source,
    Folder,
    Overwrite,
    Sequence(bool),
    Name(NameField),
    Digits,
    Compare,
    Proof,
    Refresh,
    Retry,
    Reveal,
}

impl Command {
    pub(super) fn selected(self, e: &Editor) -> bool {
        let Some(b) = &e.batch else { return false };
        let o = &b.options;
        match self {
            Self::Page(out) => b.output_page == out,
            Self::Source => o.folder.is_none() && !o.overwrite,
            Self::Folder => o.folder.is_some() && !o.overwrite,
            Self::Overwrite => o.overwrite,
            Self::Sequence(seq) => o.sequence == seq,
            Self::Compare => e.original(),
            Self::Proof => e.comparison.as_ref().is_some_and(|c| c.bytes.is_some()),
            _ => false,
        }
    }
    pub(super) fn enabled(self, e: &Editor, typing: bool) -> bool {
        let Some(b) = &e.batch else { return false };
        if typing
            || e.busy()
            || e.pending_edit() && self != Self::Page(false) && self != Self::Page(true)
        {
            return false;
        }
        match self {
            Self::Retry => b.finished && b.incomplete && !e.original() && b.plan.is_none(),
            Self::Reveal => b.current().is_some_and(Item::saved),
            Self::Page(_) => true,
            Self::Compare => e.preview.is_some() && e.history.depth() != 0 && !b.locked(),
            Self::Proof => {
                e.preview.is_some()
                    && !b.locked()
                    && b.plan.is_none()
                    && b.current().is_some_and(|i| i.checked && i.target.is_ok())
            }
            Self::Remove(row) => !b.locked() && row.map_or(b.count > 0, |i| i < b.items.len()),
            Self::Check(i, _) => !b.locked() && i < b.items.len(),
            Self::Select(_) => !b.locked() && !b.items.is_empty(),
            _ => !b.locked() && e.comparison.is_none(),
        }
    }
}

impl WorkspaceWindow {
    pub(super) fn apply_name(&mut self, id: TabId, field: NameField, cx: &mut Context<Self>) {
        if self.field.is_composing() {
            return;
        }
        let e = &mut pic_mut(cx, id).editor;
        let Some(b) = &mut e.batch else { return };
        if let Err(err) = b.options.set(field, &self.field.value) {
            self.notify(err.to_string(), cx);
            return;
        }
        self.modal = Modal::None;
        e.notice.clear();
        batch::replan(id, cx);
        cx.notify();
    }

    pub(super) fn focus_item(&mut self, id: TabId, index: usize, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, id).editor;
        if e.busy() || e.pending_edit() || self.modal != Modal::None {
            return;
        }
        let Some(b) = &mut e.batch else { return };
        if index >= b.items.len() || b.focus == Some(index) && e.preview.is_some() {
            return;
        }
        if !b.finished {
            e.notice.clear();
        }
        b.focus = Some(index);
        b.list.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        self.load_edit_preview(id, None, cx);
    }

    pub(super) fn compare_preview(&self, id: TabId, proof: bool, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, id).editor;
        let Some(p) = &e.preview else { return };
        let revision = e.revision;
        let source = p.full.clone();
        e.tiles.invalidate();
        if !proof {
            e.comparison = Some(Comparison {
                source,
                bytes: None,
            });
            return;
        }
        let Some(i) = e.batch.as_ref().and_then(|b| b.current()) else {
            return;
        };
        let Ok(t) = &i.target else { return };
        let (path, stamp, enc) = (
            i.path.clone(),
            t.stamp,
            encoding(t.format, e.quality, e.lossless),
        );
        let Some(doc) = e.base.clone() else { return };
        let version = p.source;
        e.rendering = true;
        let work = cx.background_spawn(async move {
            let _slot = raster::permit().await;
            ensure!(
                version == stamp && SourceStamp::read(&path)? == stamp,
                tr("图片已被其他程序更改，请重新打开")
            );
            let (pixels, len) = engine::proof_document_full(&doc, &source, enc)?;
            Ok::<_, anyhow::Error>(Comparison {
                source: pixels.into(),
                bytes: Some(len),
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            cx.update(|cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.rendering = false;
                match result {
                    Ok(proof) => {
                        e.tiles.invalidate();
                        e.comparison = Some(proof)
                    }
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| {
                            let err = diagnostics::reason(&err);
                            this.notify(trf!("无法编辑：{err:#}", [err]), cx)
                        });
                    }
                }
                cx.notify(tab(cx, id).owner);
            });
        })
        .detach();
    }

    pub(super) fn queue_action(
        &mut self,
        id: TabId,
        cmd: Command,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        cx.notify();
        let e = &mut pic_mut(cx, id).editor;
        if !cmd.enabled(e, self.modal != Modal::None) {
            return;
        }
        if matches!(cmd, Check(..) | Select(_) | Remove(_)) && e.comparison.take().is_some() {
            e.tiles.invalidate();
        }
        let e = &mut pic_mut(cx, id).editor;
        let revision = e.revision;
        let b = e.batch.as_mut().unwrap();
        let opts = &mut b.options;
        match cmd {
            Compare | Proof => {
                let was_selected = cmd.selected(e);
                if e.comparison.take().is_some() {
                    e.tiles.invalidate();
                }
                if !was_selected {
                    self.compare_preview(id, cmd == Proof, cx);
                }
                return;
            }
            Page(out) => {
                b.output_page = out;
                return;
            }
            Retry => {
                Self::retry_batch(id, w, cx);
                return;
            }
            Reveal => {
                if let Some(t) = b.current().and_then(|i| i.target.as_ref().ok()) {
                    let path = t.path.clone();
                    cx.reveal_path(&path);
                }
                return;
            }
            Name(field) => {
                self.field.set(&opts.text(field));
                self.modal = Modal::BatchName(field);
                w.focus(&self.focus, cx);
                return;
            }
            Check(index, shift) => b.check(index, shift),
            Select(value) => {
                b.anchor = None;
                for item in &mut b.items {
                    item.checked = value.unwrap_or(!item.checked);
                }
            }
            Remove(index) => {
                let reload = b.remove(index);
                e.notice.clear();
                if let Some(i) = b.focus {
                    b.list.scroll_to_item(i, gpui::ScrollStrategy::Nearest);
                }
                batch::replan(id, cx);
                if reload {
                    self.load_edit_preview(id, None, cx);
                }
                return;
            }
            Reselect | Folder => {
                let folder = cmd == Folder;
                let files = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: !folder,
                    directories: folder,
                    multiple: !folder,
                    prompt: Some(
                        if folder {
                            tr("选择存放图片副本的文件夹")
                        } else {
                            tr("选择要应用同一组编辑的图片")
                        }
                        .into(),
                    ),
                });
                cx.spawn_in(w, async move |this, cx| {
                    let result = files.await;
                    let _ = this.update_in(cx, |this, _, cx| {
                        let Some(e) = pending(cx, id, revision) else {
                            return;
                        };
                        if e.busy() || e.locked() {
                            return;
                        }
                        let Some(b) = &mut e.batch else { return };
                        match result {
                            Ok(Ok(Some(mut paths))) if !paths.is_empty() => {
                                if folder {
                                    b.options.folder = paths.pop();
                                    b.options.overwrite = false;
                                } else {
                                    if !paths.iter().all(|p| output::is_editable_picture(p)) {
                                        this.notify(tr("批量导出只接受支持的图片格式"), cx);
                                        return;
                                    }
                                    let first = paths[0].clone();
                                    let mut next = Batch::new(paths, &first);
                                    next.options = b.options.clone();
                                    // 新的一批必须重新选择「覆盖」，不能沿用前一批危险设置。
                                    next.options.overwrite = false;
                                    let mut old = std::mem::replace(b, next);
                                    old.dispose(cx);
                                    this.load_edit_preview(id, None, cx);
                                }
                                pic_mut(cx, id).editor.notice.clear();
                                batch::replan(id, cx);
                                cx.notify();
                            }
                            Ok(Err(error)) => this.notify(trf!("选择失败：{error:#}", [error]), cx),
                            _ => {}
                        }
                    });
                })
                .detach();
                return;
            }
            Source => {
                opts.overwrite = false;
                opts.folder = None;
            }
            Overwrite => opts.overwrite = !opts.overwrite,
            Sequence(seq) => opts.sequence = seq,
            Digits => opts.digits = opts.digits % 6 + 1,
            Refresh => {}
        }
        e.notice.clear();
        batch::replan(id, cx);
    }
}

/// 列表虚拟化只请求可见缩略图。逐张让出解码许可，导出时暂停预读；滚出缓存的
/// 旧纹理显式归还 GPUI。失败也记一项，避免坏图导致每一帧反复读盘。
pub(super) fn thumbnails(id: TabId, range: std::ops::Range<usize>, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(b) = &mut e.batch else { return };
    if range.len() == 1 && b.items.len() > 1 {
        return;
    }
    b.range = range;
    if b.loading.is_some() || e.progress.is_some() || e.rendering {
        return;
    }
    let Some(path) = b.items[b.range.clone()]
        .iter()
        .find(|i| !b.thumbs.contains_key(&i.path))
        .map(|i| i.path.clone())
    else {
        return;
    };
    // 当前画面已解码，首行缩略图直接从快览取样，避免为大图重复解码。
    let loaded = b
        .current()
        .filter(|i| i.path == path)
        .and(e.preview.as_ref())
        .and_then(|p| p.texture.clone());
    let task = cx.spawn(async move |cx| {
        let work = path.clone();
        // 令牌仅由队列任务持有；列收窄、清队列或关闭编辑后后台立即停止等待/交付。
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        let small = cx
            .background_spawn(async move {
                let active = || weak.strong_count() != 0;
                let thumbnail = |pixels: &RgbaImage| {
                    let (x, y) = pixels.dimensions();
                    let scale = (88. / x.max(y) as f32).min(1.);
                    let (w, h) = (
                        (x as f32 * scale).max(1.) as u32,
                        (y as f32 * scale).max(1.) as u32,
                    );
                    let small =
                        asakoview_image::shrink_area(pixels.as_raw(), (x, y), (w, h), active)?;
                    Some(raster::texture(small))
                };
                if let Some(loaded) = loaded {
                    return thumbnail(&rgba_from_texture(&loaded)?);
                }
                if !active() {
                    return None;
                }
                let _slot = raster::permit().await;
                if !active() {
                    return None;
                }
                asakoview_image::load_preview_while(&work, active)
                    .ok()
                    .flatten()
                    .and_then(|level| thumbnail(&level.pixels))
            })
            .await;
        cx.update(|cx| {
            let b = pic_mut(cx, id).editor.batch.as_mut().unwrap();
            b.loading = None;
            b.thumbs.insert(path, small);
            let mut retired = Vec::new();
            if b.thumbs.len() > 48 {
                let visible =
                    &b.items[b.range.start.min(b.items.len())..b.range.end.min(b.items.len())];
                b.thumbs.retain(|path, img| {
                    if visible.iter().any(|i| &i.path == path) {
                        return true;
                    }
                    if let Some(image) = img.take() {
                        retired.push(image);
                    }
                    false
                });
            }
            for texture in retired {
                cx.drop_image(texture, None);
            }
            cx.notify(tab(cx, id).owner);
        });
    });
    pic_mut(cx, id).editor.batch.as_mut().unwrap().loading = Some(task);
}
