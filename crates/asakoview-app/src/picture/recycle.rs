//! Delete 只作用于普通文件夹里、用户实际看到的那张图。确认期间不借用页码：
//! 其它窗口可以同时翻图、重排文件夹，甚至把整个标签拖到别处。
use super::*;
use asakoview_image::edit::SourceStamp;

#[cfg(windows)]
mod shell;

impl Picture {
    fn displayed_stamp(&self) -> Option<SourceStamp> {
        // 快速翻页时逻辑页码可能已经前移，画布还在回放上一帧；微缩草图也没有
        // 可验证的源文件戳。双页按阅读顺序只取首页，确认框明确列出完整路径。
        let frame = self.presented.as_ref()?;
        if self.gallery
            || self.editor.active()
            || self.strip.is_some()
            || self.turns.pending()
            || self.scan.is_some()
            || !frame.matches(self)
            || frame.draws.is_empty()
        {
            return None;
        }
        self.action_hit(Modal::None)
            .filter(|h| h.path == self.path && h.index == self.index)?
            .stamp
    }
}

/// 不把预取视为打开文件，但要保护另一窗正在看的第二页、SVG 源码和整份编辑队列。
fn in_use(id: TabId, key: &Path, cx: &App) -> bool {
    app(cx).sessions.iter().any(|(&other, e)| {
        other != id
            && match e.picture() {
                Some(p) => {
                    p.visible().iter().any(|f| file_key(f) == key) || p.editor.uses_batch_path(key)
                }
                None => e.path().is_some_and(|f| file_key(&f) == key),
            }
    })
}

impl WorkspaceWindow {
    /// 只在更高优先级的弹层、无边框、编辑器均未消费 Esc 时退出普通看图。
    /// 先决定关闭范围；确认前不移除图片，取消关窗时原标签也还在。
    pub(crate) fn exit_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.clean
            || self.drag.is_some()
            || self.modal != Modal::None
            || self.transferring.is_some()
        {
            return false;
        }
        let Some(id) = self.nav.reading() else {
            return false;
        };
        if tab(cx, id).picture().is_none_or(|p| p.editor.active()) {
            return false;
        }
        if self.nav.tabs.len() == 1
            || self.preferences(cx).pictures.escape_action == config::EscapeAction::CloseWindow
        {
            self.close_plan(save::Target::Window, w, cx);
        } else {
            self.remove(id, false, w, cx);
        }
        true
    }

    pub(crate) fn delete_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).blocked()
            || self.modal != Modal::None
            || self.closing.is_some()
            || self.drag.is_some()
            || self.typing()
        {
            return;
        }
        let Some(id) = self.nav.reading() else { return };
        let Some(p) = tab(cx, id).picture() else {
            return;
        };
        if p.editor.active() || self.transferring == Some(id) {
            return;
        }
        if p.gallery || !candidate(&p.path) {
            return self.notify(tr("只可删除文件夹里的本地图片"), cx);
        }
        let Some(stamp) = p.displayed_stamp() else {
            return self.notify(tr("请等图片显示后再删除"), cx);
        };
        let path = p.path.clone();
        let absolute = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
        let key = file_key(&path);
        let playing = p.slides.playing;
        if in_use(id, &key, cx) || !state(cx).writing.insert(key.clone()) {
            return self.notify(tr("另一个文档正在使用这个路径"), cx);
        }
        pic_mut(cx, id).slides.stop();
        // 明确标出 Cancel，使系统标题栏叉号、Esc 和默认焦点在所有语言下均安全。
        let answer = w.prompt(
            gpui::PromptLevel::Warning,
            tr("将这张图片移到回收站？"),
            Some(&absolute.to_string_lossy()),
            &[
                gpui::PromptButton::cancel(tr("取消")),
                tr("移到回收站").into(),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let confirmed = answer.await == Ok(1)
                && this
                    .update(cx, |this, cx| {
                        !app(cx).blocked()
                            && this.nav.reading() == Some(id)
                            && this.modal == Modal::None
                            && this.closing.is_none()
                            && this.transferring != Some(id)
                            && tab(cx, id).picture().is_some_and(|p| {
                                p.path == path && p.displayed_stamp() == Some(stamp)
                            })
                            && !in_use(id, &key, cx)
                    })
                    .unwrap_or(false);
            let recycled = confirmed && recycle(absolute, stamp).await;
            // 即使发起操作的窗口已经关闭，也要归还路径锁、更新其余窗口的目录快照。
            cx.update(|cx| {
                state(cx).writing.remove(&key);
                if recycled {
                    after_recycle(&path, &key, cx);
                } else if playing
                    && let Some(entry) = state(cx).sessions.get_mut(&id)
                    && let Some(p) = entry.picture_mut()
                    && p.path == path
                    && !p.editor.active()
                    && p.parked_at.is_none()
                {
                    p.slides.playing = true;
                    let owner = entry.owner;
                    cx.notify(owner);
                }
            });
            if confirmed && !recycled {
                let _ = this.update(cx, |this, cx| {
                    this.notify(tr("无法移到回收站，请检查文件和回收站设置"), cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(windows)]
async fn recycle(path: PathBuf, stamp: SourceStamp) -> bool {
    // Shell 文件操作需要独立 STA；不要占住绘制线程或改变 GPUI 工作线程的 COM 模型。
    // 只有用户按下确认按钮才短暂启动；失败时不尝试普通文件删除。
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("image-recycle".into())
        .spawn(move || {
            let _ = tx.try_send(shell::recycle(&path, stamp).is_ok());
        })
        .is_ok()
        && rx.recv().await.unwrap_or(false)
}

#[cfg(not(windows))]
async fn recycle(_: PathBuf, _: SourceStamp) -> bool {
    false
}

/// 当前图片被删时原位显示下一张；删到末尾则退一张。其它标签仍看原来的图片。
fn successor(current: usize, removed: usize, len: usize) -> Option<usize> {
    let last = len.checked_sub(2)?;
    Some((current - usize::from(removed < current)).min(last))
}

fn after_recycle(path: &Path, key: &Path, cx: &mut App) {
    // 沿用覆盖原图时的失效通道，同时撤销旧图在其它窗口的预读、解码和 LRU 项。
    raster::cache::written(path, cx);
    let a = state(cx);
    if let Some(i) = a
        .config
        .recent_files
        .iter()
        .position(|p| file_key(p) == key)
    {
        a.config.recent_files.remove(i);
        a.save();
    }
    // 以当前的标签归属为准，不抢回用户后来选中的标签。图集的页序由插件决定。
    for h in cx
        .windows()
        .into_iter()
        .filter_map(|h| h.downcast::<WorkspaceWindow>())
    {
        let _ = h.update(cx, |this, w, cx| {
            for id in this.nav.tabs.clone() {
                let Some(p) = tab(cx, id).picture() else {
                    continue;
                };
                if p.gallery || p.editor.active() || file_key(&p.path).parent() != key.parent() {
                    continue;
                }
                // 如果另一个标签的旧快照尚未交付，重启该扫描，避免刚移除的路径重现。
                if p.scan.is_some() {
                    this.refresh_folder(id, w, cx);
                }
                let p = pic(cx, id);
                let Some(removed) = (p.path == path)
                    .then_some(p.index)
                    .or_else(|| p.files.iter().position(|f| f == path))
                    .or_else(|| p.files.iter().position(|f| file_key(f) == key))
                else {
                    continue;
                };
                let Some(next) = successor(p.index, removed, p.files.len()) else {
                    this.remove(id, false, w, cx);
                    continue;
                };
                // 同目录的其它标签也可能持有一份候场快照。先解除对同一份文件
                // 列表的引用，避免删除单张时让 Arc::make_mut 复制整个大型文件夹。
                raster::forget_frame(id, cx);
                let p = pic_mut(cx, id);
                p.list_revision += 1;
                p.reset_turns();
                p.menu_hit = None;
                Arc::make_mut(&mut p.files).remove(removed);
                if p.index == removed {
                    p.forward = next == removed;
                    p.jump(next);
                    state(cx).open_document_zoom(id, true);
                    if this.nav.reading() == Some(id) {
                        w.set_window_title(&tab(cx, id).window_title());
                        this.reveal = true;
                        this.tracks.reset();
                    }
                } else {
                    p.index = next;
                }
                cx.notify();
            }
        });
    }
}

#[test]
fn deletion_keeps_other_pages_and_clamps_the_last_page() {
    assert_eq!(successor(0, 0, 1), None);
    assert_eq!(successor(0, 0, 3), Some(0));
    assert_eq!(successor(1, 1, 3), Some(1));
    assert_eq!(successor(2, 2, 3), Some(1));
    assert_eq!(successor(2, 0, 3), Some(1));
    assert_eq!(successor(0, 2, 3), Some(0));
}
