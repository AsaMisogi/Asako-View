//! 选择文件在原生窗口完成；之后只按 TabId + 修订号投递。
//! 一次最多解码/编码一张。批量可在两张之间停止，已导出的副本仍然可用。
use super::*;

#[derive(Default)]
pub(super) struct Progress {
    pub(super) done: usize,
    pub(super) total: usize,
    pub(super) cancel: bool,
}

struct Plan {
    inputs: Vec<PathBuf>,
    destination: PathBuf,
    batch: bool,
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
            !inputs.is_empty()
                && inputs
                    .iter()
                    .all(|p| DocumentKind::from_path(p) == Some(DocumentKind::Image)),
            tr("批量导出只接受支持的图片格式")
        );
        Ok(Some(inputs))
    }
}

impl WorkspaceWindow {
    pub fn prompt_batch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let files = batch_files(cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = files.await;
            let _ = this.update_in(cx, |this, w, cx| match result {
                Ok(Some(inputs)) => this.open_image_editor(inputs, true, w, cx),
                Err(error) => this.notify(trf!("选择失败：{error:#}", [error]), cx),
                _ => {}
            });
        })
        .detach();
    }
    pub fn open_image_editor(
        &mut self,
        mut paths: Vec<PathBuf>,
        batch: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing.is_some() || app(cx).backup_busy {
            return;
        }
        self.parked = false;
        self.frame.bare = false;
        self.leave_split(w, cx);
        let mut seen = HashSet::new();
        paths.retain(|p| seen.insert(file_key(p)));
        // 编辑任务有独立标签，不能用外部请求清空原先编辑器的步骤或替换导出队列。
        for path in paths.iter().take(if batch { 1 } else { paths.len() }) {
            let id = app(cx).next_id + 1;
            self.add_picture(path.clone(), true, true, None, w, cx);
            self.start_picture_edit(id, w, cx);
            if batch {
                pic_mut(cx, id).editor.batch = paths.clone();
            }
        }
        cx.notify();
    }

    /// 先选择输入，取消不会打断看图。保留当前图作样板，只有明确选中的原件才导出。
    pub(crate) fn choose_batch(&mut self, id: TabId, w: &mut Window, cx: &mut Context<Self>) {
        let p = pic(cx, id);
        let source = p.path.clone();
        let revision = p.editor.revision();
        let files = batch_files(cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = files.await;
            let _ = this.update_in(cx, |this, w, cx| {
                if this.nav.reading() != Some(id)
                    || !tab(cx, id).picture().is_some_and(|p| {
                        p.path == source && p.editor.revision() == revision && !p.editor.busy()
                    })
                {
                    return;
                }
                match result {
                    Ok(Some(inputs)) => {
                        this.start_picture_edit(id, w, cx);
                        pic_mut(cx, id).editor.batch = inputs;
                        cx.notify();
                    }
                    Ok(None) => {}
                    Err(error) => this.notify(trf!("选择失败：{error:#}", [error]), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn choose_output(
        &mut self,
        id: TabId,
        batch: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic(cx, id);
        let e = &p.editor;
        if e.busy() || e.preview.is_none() || self.modal == Modal::PictureText {
            return;
        }
        let revision = e.revision();
        let format = e.format;
        let dialog = if batch {
            let inputs = e.batch.clone();
            let files = inputs.is_empty().then(|| batch_files(cx));
            cx.spawn_in(w, async move |_, cx| -> Result<Option<Plan>> {
                let inputs = if let Some(files) = files {
                    let Some(selected) = files.await? else {
                        return Ok(None);
                    };
                    selected
                } else {
                    inputs
                };
                let folder = cx.update(|_, cx| {
                    cx.prompt_for_paths(gpui::PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some(tr("选择存放图片副本的文件夹").into()),
                    })
                })?;
                Ok(folder
                    .await??
                    .and_then(|mut folders| folders.pop())
                    .map(|destination| Plan {
                        inputs,
                        destination,
                        batch,
                    }))
            })
        } else {
            let dir = p.path.parent().unwrap_or_else(|| Path::new("."));
            let name = engine::suggested_name(&p.path, format);
            let save = cx.prompt_for_new_path(dir, Some(&name));
            let inputs = vec![p.path.clone()];
            cx.spawn_in(w, async move |_, _| -> Result<Option<Plan>> {
                Ok(save.await??.map(|destination| Plan {
                    inputs,
                    destination,
                    batch,
                }))
            })
        };
        cx.spawn_in(w, async move |this, cx| {
            let result = dialog.await;
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                match result {
                    Ok(Some(plan)) if !e.busy() => this.run_export(id, plan, cx),
                    Err(err) => {
                        e.notice = trf!("导出失败：{err:#}", [err]);
                        let message = e.notice.clone();
                        this.notify(message, cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn run_export(&self, id: TabId, plan: Plan, cx: &mut Context<Self>) {
        let p = pic_mut(cx, id);
        let source = file_key(&p.path);
        let e = &mut p.editor;
        let Some(preview) = &e.preview else { return };
        let stamp = preview.source;
        let revision = e.revision;
        let ops = Arc::new(e.history.ops.clone());
        let encoding = e.encoding();
        let Plan {
            inputs,
            destination,
            batch,
        } = plan;
        let total = inputs.len();
        e.progress = Some(Progress {
            total,
            ..Default::default()
        });
        e.notice.clear();
        cx.notify();
        cx.spawn(async move |_, cx| {
            let mut successes = 0;
            let mut failures = Vec::new();
            let mut last_output = None;
            let mut current_saved = false;
            for (i, input) in inputs.into_iter().enumerate() {
                let stop = cx.update(|cx| {
                    let Some(editor) = pending(cx, id, revision) else {
                        return true;
                    };
                    let Some(progress) = editor.progress.as_mut() else {
                        return true;
                    };
                    progress.done = i;
                    let stop = progress.cancel;
                    // 长批次只唤醒持有此标签的窗口，不让其它阅读窗口逐张重绘。
                    let owner = tab(cx, id).owner;
                    cx.notify(owner);
                    stop
                });
                if stop {
                    break;
                }
                let is_current = file_key(&input) == source;
                let name = input
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let out = destination.clone();
                let edits = ops.clone();
                let result = cx
                    .background_spawn(async move {
                        let _slot = raster::permit().await;
                        engine::export(
                            &input,
                            &out,
                            batch,
                            is_current.then_some(stamp),
                            &edits,
                            encoding,
                        )
                    })
                    .await;
                match result {
                    Ok(path) => {
                        current_saved |= is_current;
                        last_output = Some(path);
                        successes += 1;
                    }
                    Err(err) => failures.push(format!("{name}：{err:#}")),
                }
            }
            cx.update(|cx| {
                let Some(e) = pending(cx, id, revision) else {
                    return;
                };
                e.progress = None;
                if current_saved {
                    e.history.saved = Some(e.history.ops.len());
                }
                let stopped = successes + failures.len() < total;
                let summary = if !batch {
                    match &last_output {
                        Some(path) => trf!("已导出：{}", path.display()),
                        None => trf!("导出失败：{}", failures.join("；")),
                    }
                } else {
                    let status = if stopped {
                        tr("已停止")
                    } else {
                        tr("批量完成")
                    };
                    trf!(
                        "{status} · {successes}/{total} 张已导出，{} 张失败",
                        [status, successes, total],
                        failures.len()
                    )
                };
                e.notice = summary.clone();
                if !failures.is_empty() && batch {
                    e.notice.push_str(&format!("\n{}", failures.join("\n")));
                }
                // 标签可能已拆到别的窗口。只通知现在的所有者，不强制切回编辑页。
                for handle in cx
                    .windows()
                    .into_iter()
                    .filter_map(|h| h.downcast::<Self>())
                {
                    if handle.read(cx).is_ok_and(|v| v.nav.tabs.contains(&id)) {
                        let _ = handle.update(cx, |this, w, cx| {
                            if last_output
                                .as_ref()
                                .is_some_and(|path| file_key(path).parent() == source.parent())
                            {
                                this.refresh_folder(id, w, cx);
                            }
                            this.notify(summary, cx);
                        });
                        break;
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
}
