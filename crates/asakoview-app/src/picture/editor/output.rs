//! 选择文件在原生窗口完成；之后只按 TabId + 修订号投递。
//! 一次最多解码/编码一张。批量可在两张之间停止，已导出的副本仍然可用。
use super::*;

#[derive(Default)]
pub(super) struct Progress {
    pub(super) done: usize,
    pub(super) current: usize,
    pub(super) total: usize,
    pub(super) cancel: bool,
}

struct Job {
    input: PathBuf,
    target: batch::Target,
}

pub(super) fn is_editable_picture(path: &Path) -> bool {
    crate::picture::candidate(path)
}

fn batch_files(cx: &mut App) -> impl Future<Output = Result<Option<Vec<PathBuf>>>> + use<> {
    let files = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(tr("选择要应用同一组编辑的图片").into()),
    });
    async move {
        let Some(inputs) = files.await?? else {
            return Ok(None);
        };
        ensure!(
            !inputs.is_empty() && inputs.iter().all(|p| is_editable_picture(p)),
            tr("批量导出只接受支持的图片格式")
        );
        Ok(Some(inputs))
    }
}

/// 窗口间只共享原始只读数据。预览图集、任务、进度和撤销栈各自独立。
pub(crate) enum EditRequest {
    Images(Vec<PathBuf>),
    Snapshot(PathBuf, tempfile::TempDir, PathBuf),
    Viewer(PathBuf, Option<raster::EditHandoff>),
    Batch(PathBuf, Box<Editor>, Option<raster::EditHandoff>),
}

impl EditRequest {
    pub(crate) fn batch(inputs: Vec<PathBuf>) -> Self {
        // 系统菜单、托盘和文件选择器均已验证至少有一张图片。
        let source = inputs[0].clone();
        Self::from_sample(inputs, source, None)
    }

    pub(super) fn from_sample(
        inputs: Vec<PathBuf>,
        source: PathBuf,
        sample: Option<&Editor>,
    ) -> Self {
        let mut b = Batch::new(inputs, &source);
        let mut e = Editor::fresh();
        if let Some(sample) = sample {
            e.history = sample.history.clone();
            e.format = sample.format;
            e.quality = sample.quality;
            e.lossless = sample.lossless;
            e.options = sample.options.clone();
            if let Some(index) = b.focus {
                b.items[index].stamp = sample.preview.as_ref().map(|p| p.source);
            }
        }
        if let Some(index) = b.focus {
            b.list.scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
        e.batch = Some(b);
        let shared = sample
            .and_then(|s| s.preview.as_ref())
            .filter(|p| p.path == source)
            .map(|p| raster::EditHandoff {
                borrowed: true,
                stamp: p.source,
                original: Some(p.full.clone()),
                texture: p.texture.clone(),
            });
        Self::Batch(source, Box::new(e), shared)
    }

    pub(crate) fn open(self, cx: &mut App) {
        cx.spawn(async move |cx| {
            routing::open_editor(None, self, cx).await;
        })
        .detach();
    }
}

impl WorkspaceWindow {
    /// 包含就地编辑标签的窗口也暂不接收普通打开请求，避免切走正在修改的画布。
    /// 编辑结束后自动恢复接收，不会因拆分标签或关窗留下过期的窗口标记。
    pub(crate) fn has_image_editor(&self, cx: &App) -> bool {
        self.nav.tabs.iter().any(|id| {
            app(cx)
                .sessions
                .get(id)
                .and_then(TabEntry::picture)
                .is_some_and(|p| p.editor.active())
        })
    }

    pub fn prompt_batch(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // 托盘没有样板：不创建临时图片，也不把空路径写进最近记录。
        EditRequest::from_sample(vec![], PathBuf::new(), None).open(cx);
    }

    pub(crate) fn open_image_editor(
        &mut self,
        request: EditRequest,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        if self.closing.is_some() || app(cx).blocked() {
            return None;
        }
        // 专窗最后一个编辑标签移除后也不是阅读窗，不能依赖关窗时的标签列表判断。
        self.mark_editor_window();
        self.frame.bare = false;
        self.leave_split(w, cx);
        // 系统菜单一次传入多张单图时，只在这扇新窗内开标签。批量始终只有一个队列。
        let mut attach = |path: PathBuf, mut editor: Editor, shared| {
            let has_source = !path.as_os_str().is_empty() && editor.snapshot.is_none();
            let id = self.create_picture(path, has_source, w, cx);
            editor.detached = true;
            editor.init_sidebar(&prefs(cx).pictures);
            pic_mut(cx, id).editor = editor;
            self.load_edit_preview(id, shared, cx);
            self.attach(id, true, None, w, cx);
            id
        };
        match request {
            EditRequest::Snapshot(path, dir, folder) => {
                let mut editor = Editor::fresh();
                editor.snapshot = Some((dir, folder));
                Some(attach(path, editor, None))
            }
            EditRequest::Viewer(source, shared) => {
                attach(source, Editor::fresh(), shared);
                None
            }
            EditRequest::Batch(source, editor, shared) => {
                let id = attach(source, *editor, shared);
                batch::replan(id, cx);
                Some(id)
            }
            EditRequest::Images(paths) => {
                let mut seen = HashSet::new();
                for path in paths {
                    if seen.insert(file_key(&path)) {
                        attach(path, Editor::fresh(), None);
                    }
                }
                None
            }
        }
    }

    /// 只合并连续的经典菜单请求；已开始输出、切换模式或关闭的标签不能再接收文件。
    pub(crate) fn extend_explorer_batch(id: TabId, path: &Path, cx: &mut App) -> bool {
        let Some(p) = state(cx)
            .sessions
            .get_mut(&id)
            .and_then(TabEntry::picture_mut)
        else {
            return false;
        };
        let e = &mut p.editor;
        let Some(b) = e.batch.as_mut() else {
            return false;
        };
        if e.progress.is_some()
            || e.confirming
            || b.finished
            || b.options.overwrite
            || e.history.depth() != 0
        {
            return false;
        }
        let key = file_key(path);
        if !b.items.iter().any(|i| file_key(&i.path) == key) {
            b.items.push(batch::Item::new(path.to_owned()));
            batch::replan(id, cx);
            cx.notify(tab(cx, id).owner);
        }
        true
    }

    /// 「添加文件」与拖放共用去重、预览与安全策略。不能在导出过程中改变任务清单。
    pub(crate) fn append_batch(&mut self, id: TabId, inputs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.nav.reading() != Some(id) || inputs.is_empty() {
            return;
        }
        let p = pic_mut(cx, id);
        let e = &mut p.editor;
        if e.busy() || e.locked() || self.modal != Modal::None || e.comparison.is_some() {
            self.notify(tr("请先完成当前操作"), cx);
            return;
        }
        let Some(b) = e.batch.as_mut() else { return };
        let mut seen: HashSet<_> = b.items.iter().map(|i| file_key(&i.path)).collect();
        let reload = b.items.is_empty();
        let old = b.items.len();
        b.items.extend(
            inputs
                .into_iter()
                .filter(|p| seen.insert(file_key(p)))
                .map(batch::Item::new),
        );
        if old == b.items.len() {
            return;
        }
        b.options.overwrite = false;
        e.notice.clear();
        if reload {
            b.focus = Some(0);
            self.load_edit_preview(id, None, cx);
        }
        batch::replan(id, cx);
        cx.notify();
    }

    /// 单张转批量不丢弃样板编辑。列表内可继续追加，取消选择不影响原状态。
    pub(crate) fn choose_batch(
        &mut self,
        id: TabId,
        source: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic(cx, id);
        if p.editor.pending_edit() || p.editor.busy() {
            return;
        }
        if p.editor.batch.is_none() {
            let sample = p.editor.active().then_some(&p.editor);
            let mut request = EditRequest::from_sample(vec![], source, sample);
            if sample.is_none()
                && let EditRequest::Batch(path, _, shared) = &mut request
            {
                *shared = raster::share_preview(p, path);
            }
            request.open(cx);
            return;
        }
        let original = p.path.clone();
        let revision = p.editor.revision();
        let files = batch_files(cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = files.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.nav.reading() != Some(id)
                    || !tab(cx, id).picture().is_some_and(|p| {
                        p.path == original
                            && p.editor.revision() == revision
                            && !p.editor.busy()
                            && !p.editor.locked()
                    })
                {
                    return;
                }
                match result {
                    Ok(Some(inputs)) => this.append_batch(id, inputs, cx),
                    Ok(None) => {}
                    Err(error) => this.notify(trf!("选择失败：{error:#}", [error]), cx),
                }
            });
        })
        .detach();
    }

    /// 重试不走 replan：清空旧结果会丢失原位覆盖锁。只重查原计划未通过的行，
    /// 已通过的仍按原路径和版本戳发布，副本遇到同名文件仍由 noclobber 拒绝。
    pub(super) fn retry_batch(id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, id).editor;
        let b = e.batch.as_ref().unwrap();
        if b.pending_rows().all(|(_, i)| i.target.is_ok()) {
            Self::confirm_batch(id, w, cx);
            return;
        }
        let revision = e.revision;
        let check = b.check_targets(e.format);
        e.confirming = true;
        cx.spawn_in(w, async move |this, cx| {
            let plan = cx.background_spawn(check).await;
            let _ = this.update_in(cx, |_, w, cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.confirming = false;
                e.batch.as_mut().unwrap().apply_plan(plan);
                Self::confirm_batch(id, w, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_batch(id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let e = &pic(cx, id).editor;
        let revision = e.revision;
        let b = e.batch.as_ref().unwrap();
        let count = b.pending_rows().filter(|(_, i)| i.target.is_ok()).count();
        if b.options.overwrite && count > 0 {
            let message = trf!(
                "将原位替换 {} 张图片，不能撤销。仅保留静态像素，原始元数据会丢失。",
                count
            );
            let answer = w.prompt(
                gpui::PromptLevel::Warning,
                tr("确认覆盖原图？"),
                Some(&message),
                &[tr("取消"), tr("覆盖原图")],
                cx,
            );
            pic_mut(cx, id).editor.confirming = true;
            cx.spawn(async move |_, cx| {
                let accepted = answer.await == Ok(1);
                cx.update(|cx| {
                    let Some(e) = pending(cx, id, revision) else {
                        return;
                    };
                    e.confirming = false;
                    if accepted {
                        Self::run_export(id, None, cx);
                    }
                    cx.notify(tab(cx, id).owner);
                });
            })
            .detach();
        } else {
            Self::run_export(id, None, cx);
        }
    }

    pub(super) fn choose_output(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        self.choose_named_output(id, true, w, cx);
    }

    pub(crate) fn save_picture_copy(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let e = &mut pic_mut(cx, id).editor;
        if e.busy() || e.pending_edit() || e.original() || e.preview.is_none() {
            return self.notify(tr("请先应用当前编辑并等待预览完成"), cx);
        }
        if let Some(b) = &mut e.batch
            && b.options.overwrite
        {
            if b.finished || b.plan.is_some() {
                return self.notify(tr("请先完成当前操作"), cx);
            }
            b.options.overwrite = false;
            batch::replan(id, cx);
            return self.notify(tr("已切换为副本模式，请确认批量输出计划"), cx);
        }
        self.choose_named_output(id, true, w, cx);
    }
    pub(crate) fn choose_named_output(
        &mut self,
        id: TabId,
        suggest_copy: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic(cx, id);
        let e = &p.editor;
        if e.busy() || e.pending_edit() || self.modal != Modal::None || e.original() {
            return;
        }
        let revision = e.revision();
        if let Some(b) = &e.batch {
            if b.plan.is_some() || b.ready == 0 || b.finished {
                return;
            }
            Self::confirm_batch(id, w, cx);
            cx.notify();
            return;
        }
        let Some(preview) = &e.preview else { return };
        let stamp = preview.source;
        let input = p.path.clone();
        let format = e.format;
        // 快照目录会随窗口回收，导出对话框必须指向真实项目目录。
        let folder = e
            .snapshot
            .as_ref()
            .map(|(_, folder)| folder.clone())
            .unwrap_or_else(|| input.parent().unwrap_or(Path::new(".")).to_owned());
        let name =
            suggest_copy.then(|| engine::suggested_name_with_suffix(&input, format, tr("-副本")));
        // 打开系统保存框期间锁定编辑操作，防止重复弹窗或修改修订号后静默丢弃保存。
        pic_mut(cx, id).editor.confirming = true;
        let save = cx.prompt_for_new_path(&folder, name.as_deref());
        cx.spawn_in(w, async move |this, cx| {
            let result = save.await.map_err(anyhow::Error::from).and_then(|v| v);
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(p) = state(cx)
                    .sessions
                    .get_mut(&id)
                    .and_then(TabEntry::picture_mut)
                {
                    p.editor.confirming = false;
                }
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                match result {
                    Ok(Some(path)) if !e.busy() && e.batch.is_none() => Self::run_export(
                        id,
                        Some(Job {
                            input,
                            target: batch::Target {
                                path,
                                stamp,
                                format,
                            },
                        }),
                        cx,
                    ),
                    Err(err) => {
                        e.notice = trf!("导出失败：{err:#}", [err]);
                        let message = e.notice.clone();
                        this.notify(message, cx);
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 冻结用户看见的文件名、原件版本和操作栈。副本在预览之后被抢占时宁可报错，
    /// 不自动改写别的路径。单张和批量共用逐张调度，但覆盖没有可自由指定的写入路径。
    fn run_export(id: TabId, single: Option<Job>, cx: &mut App) {
        if app(cx).blocked() {
            return;
        }
        let p = pic_mut(cx, id);
        let source = file_key(&p.path);
        let e = &mut p.editor;
        let revision = e.revision;
        let sample = e.history.snapshot();
        // 对当前文件直接复用只读源；其它行依次打开、编码、释放，绝不并行持有整队图片。
        let loaded = e
            .preview
            .as_ref()
            .map(|p| (file_key(&p.path), p.source, p.full.clone()));
        let quality = e.quality;
        let lossless = e.lossless;
        let overwrite = e.batch.as_ref().is_some_and(|b| b.options.overwrite);
        let jobs: Vec<_> = if let Some(job) = single {
            vec![(0, Ok(job))]
        } else {
            e.batch
                .as_ref()
                .unwrap()
                .pending_rows()
                .map(|(row, i)| {
                    (
                        row,
                        i.target.clone().map(|target| Job {
                            input: i.path.clone(),
                            target,
                        }),
                    )
                })
                .collect()
        };
        let total = jobs.len();
        let Some(&(current, _)) = jobs.first() else {
            return;
        };
        if let Some(b) = &e.batch {
            b.list
                .scroll_to_item(current, gpui::ScrollStrategy::Nearest);
        }
        e.progress = Some(Progress {
            total,
            current,
            ..Default::default()
        });
        e.notice.clear();
        cx.spawn(async move |cx| {
            let mut successes = 0;
            let mut failed = 0;
            let mut last_output = None;
            let mut error = String::new();
            let mut current_saved = false;
            let mut jobs = jobs.into_iter().peekable();
            while let Some((row, job)) = jobs.next() {
                if cx.update(|cx| {
                    pending(cx, id, revision)
                        .and_then(|e| e.progress.as_ref())
                        .is_none_or(|p| p.cancel)
                }) {
                    break;
                }
                let result = match job {
                    Err(reason) => Err(reason),
                    Ok(Job { input, target }) => {
                        let edits = sample.clone();
                        let ready = loaded
                            .as_ref()
                            .filter(|(path, stamp, _)| {
                                *path == file_key(&input) && *stamp == target.stamp
                            })
                            .map(|(_, _, s)| s.clone());
                        let is_current = file_key(&input) == source;
                        let result = cx
                            .background_spawn(async move {
                                let _slot = raster::permit().await;
                                let encoding = encoding(target.format, quality, lossless);
                                ensure!(
                                    SourceStamp::read(&input)? == target.stamp,
                                    tr("图片已被其他程序更改，请重新打开")
                                );
                                let full = match ready {
                                    Some(s) => s,
                                    None => read_source(&input, target.stamp, |_| {})?,
                                };
                                let (doc, _) =
                                    project_sample(edits.as_ref(), &input, target.stamp, &full)?;
                                if overwrite {
                                    compose::overwrite_document(
                                        &input,
                                        target.stamp,
                                        &doc,
                                        &full,
                                        encoding,
                                    )
                                } else {
                                    engine::export_document(&doc, &full, &target.path, encoding)
                                }
                            })
                            .await
                            .map_err(|err| diagnostics::reason(&err));
                        current_saved |= is_current && result.is_ok();
                        result
                    }
                };
                let status = match result {
                    Ok(path) => {
                        cx.update(|cx| raster::cache::written(&path, cx));
                        last_output = Some(path);
                        successes += 1;
                        Ok(())
                    }
                    Err(reason) => {
                        failed += 1;
                        error = reason.clone();
                        Err(reason)
                    }
                };
                cx.update(|cx| {
                    let Some(e) = pending(cx, id, revision) else {
                        return;
                    };
                    if let Some(p) = e.progress.as_mut() {
                        p.done += 1;
                        p.current = jobs.peek().map_or(usize::MAX, |(next, _)| *next);
                    }
                    if let Some(b) = e.batch.as_mut() {
                        b.record(row, status);
                        if let Some((next, _)) = jobs.peek() {
                            b.list.scroll_to_item(*next, gpui::ScrollStrategy::Nearest);
                        }
                    }
                    cx.notify(tab(cx, id).owner);
                });
            }
            cx.update(|cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.progress = None;
                e.finish_export(current_saved);
                let summary = if let Some(b) = e.batch.as_mut() {
                    // 摘要按整批累计，避免重试后显示“1/1”掩盖前一轮的结果。
                    let stopped = successes + failed < total;
                    let (successes, total) = (b.written, b.count);
                    let failed = b
                        .pending_rows()
                        .filter(|(_, i)| matches!(i.result, Some(Err(_))))
                        .count();
                    let status = if stopped {
                        tr("已停止")
                    } else if b.incomplete {
                        tr("批量未完成")
                    } else {
                        tr("批量完成")
                    };
                    trf!(
                        "{status} · {successes}/{total} 张已导出，{} 张失败",
                        [status, successes, total],
                        failed
                    )
                } else if let Some(path) = last_output {
                    trf!("已导出：{}", path.display())
                } else {
                    trf!("导出失败：{}", error)
                };
                e.notice = summary.clone();
                // 拆窗后仍交给当前标签所有者，而不是最初发起任务的窗口。
                for handle in cx
                    .windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<Self>())
                {
                    if handle.read(cx).is_ok_and(|v| v.nav.tabs.contains(&id)) {
                        let _ = handle.update(cx, |this, _, cx| this.notify(summary, cx));
                        break;
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
}
