//! 更新任务在应用级共享，窗口只负责展示。检查与下载都不堵塞绘制；安装走正常退出保护。
use super::*;
use asakoview_core::config::UpdateSource;
use asakoview_update::{Offer, Ready, Source};
use std::sync::atomic::{AtomicBool, Ordering};
type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    AutoCheck,
    Source(UpdateSource),
    Check,
    Download(bool),
    Cancel,
    Open,
    Restart,
}
enum Note {
    Text(&'static str),
    Check(anyhow::Error),
    Download(anyhow::Error),
    Restart(anyhow::Error),
}
impl Note {
    // 不缓存翻译结果：从备份恢复语言或切换语言后，同一条错误仍可重绘。
    fn render(&self) -> String {
        match self {
            Self::Text(key) => tr(key).into(),
            Self::Check(err) => {
                let e = diagnostics::reason(err);
                trf!("检查未完成：{e:#}", [e])
            }
            Self::Download(err) => {
                let e = diagnostics::reason(err);
                trf!("下载未完成：{e:#}", [e])
            }
            Self::Restart(err) if err.is::<asakoview_update::ApprovalFailed>() => {
                diagnostics::reason(err)
            }
            Self::Restart(err) => {
                let e = diagnostics::reason(err);
                trf!("更新助手启动失败：{e:#}", [e])
            }
        }
    }
}

fn route(source: UpdateSource) -> Source {
    match source {
        UpdateSource::Auto => Source::Auto,
        UpdateSource::Mirror => Source::Mirror,
        UpdateSource::GitHub => Source::GitHub,
    }
}

#[derive(Default)]
pub struct State {
    pub checking: bool,
    pub restarting: bool,
    pub offer: Option<Offer>,
    pub ready: Option<Ready>,
    note: Option<Note>,
    pub transfer: Option<(u64, u64)>,
    cancel: Option<Arc<AtomicBool>>,
}
impl State {
    pub fn note(&self) -> Option<String> {
        self.note.as_ref().map(Note::render)
    }

    // 不可原地安装时，提醒本身就是打开目录的入口，其他情况只进入更新详情。
    pub fn reminder(&self) -> Option<(&'static str, String)> {
        let version = self.available_version()?;
        let action = if self.folder_only() {
            tr("打开目录")
        } else {
            tr("查看更新")
        };
        Some((
            action,
            trf!("新版本 v{version} · {action}", [version, action]),
        ))
    }

    fn folder_only(&self) -> bool {
        self.ready.as_ref().is_some_and(|r| !r.can_install)
    }

    /// 只撤销失效的本地文件，保留可用的 offer。拒绝 UAC 并不意味着文件失效。
    fn recover_missing(&mut self) -> bool {
        if self.ready.as_ref().is_some_and(|r| !r.is_present()) {
            self.ready = None;
            self.note = Some(Note::Text("更新文件已移走或不完整，请重新下载。"));
            true
        } else {
            false
        }
    }

    fn restart_failed(&mut self, error: anyhow::Error) {
        if !self.recover_missing() {
            self.note = Some(Note::Restart(error));
        }
    }

    pub fn busy(&self) -> bool {
        self.checking || self.restarting || self.transfer.is_some()
    }

    /// 返回当前可升级的新版本号（发现新版本或已下载待安装时均为 `Some`）。
    pub fn available_version(&self) -> Option<&str> {
        self.offer.as_ref().map(|o| o.version.as_str())
    }
}
pub fn startup(cx: &mut Cx) {
    // 先给启动文件的首屏让路；2 秒后后台静默清理历史暂存目录，并按配置自动检查一次新版本。
    // 直接通过 AsyncApp 触发检查，避免用户在 2 秒内切换或关闭首个窗口导致本次检查被跳过。
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.background_spawn(async move {
            asakoview_update::cleanup_old_stages();
        })
        .detach();
        cx.update(|cx| {
            let a = app(cx);
            if a.config.check_updates && a.updates.note.is_none() && a.updates.offer.is_none() {
                check_app(Some(this), cx);
            }
        });
    })
    .detach();
}
fn check(cx: &mut Cx) {
    let weak = cx.entity().downgrade();
    check_app(Some(weak), cx);
}
fn check_app(notify_target: Option<gpui::WeakEntity<WorkspaceWindow>>, cx: &mut App) {
    let a = state(cx);
    if a.test || a.updates.busy() || a.updates.ready.is_some() {
        return;
    }
    let source = route(a.config.update_source);
    a.updates = State {
        checking: true,
        ..Default::default()
    };
    let job = cx.background_spawn(async move { asakoview_update::check(source) });
    cx.spawn(async move |cx| {
        let result = job.await;
        let version = cx.update(|cx| {
            let updates = &mut state(cx).updates;
            updates.checking = false;
            match result {
                Ok(Some(offer)) => updates.offer = Some(offer),
                Ok(None) => updates.note = Some(Note::Text("已是最新版本")),
                Err(e) => updates.note = Some(Note::Check(e)),
            }
            let v = updates.offer.as_ref().map(|o| o.version.clone());
            // 刷新所有窗口，使标题栏和首页的更新提醒按钮立即显现。
            cx.refresh_windows();
            v
        });
        if let (Some(version), Some(this)) = (version, notify_target) {
            let _ = this.update(cx, |this, cx| {
                this.notify(
                    trf!("发现 v{version}，可在「设置 → 关于」更新", [version]),
                    cx,
                )
            });
        }
    })
    .detach();
    cx.refresh_windows();
}
fn download(full: bool, cx: &mut Cx) {
    let a = state(cx);
    if a.test || a.updates.busy() || a.updates.ready.is_some() {
        return;
    }
    let Some(offer) = a.updates.offer.clone() else {
        return;
    };
    a.updates.note = None;
    a.updates.transfer = Some((
        0,
        if full {
            offer.full_size
        } else {
            offer.patch_size.unwrap_or(offer.full_size)
        },
    ));
    let cancel = Arc::new(AtomicBool::new(false));
    a.updates.cancel = Some(cancel.clone());
    // 进度通知限速并合并，无论磁盘或网络多快都不会排队几十万次刷新。
    let (tx, rx) = async_channel::bounded(1);
    let job = cx.background_spawn(async move {
        let mut at = Instant::now();
        asakoview_update::download(&offer, full, |current, total| {
            if current == total || at.elapsed() >= Duration::from_millis(100) {
                let _ = tx.try_send((current, total));
                at = Instant::now();
            }
            !cancel.load(Ordering::Relaxed)
        })
    });
    cx.spawn(async move |_, cx| {
        while let Ok(progress) = rx.recv().await {
            cx.update(|cx| {
                state(cx).updates.transfer = Some(progress);
                cx.refresh_windows();
            });
        }
        let result = job.await;
        cx.update(|cx| {
            let u = &mut state(cx).updates;
            let cancelled = u.cancel.take().is_some_and(|f| f.load(Ordering::Relaxed));
            u.transfer = None;
            match result {
                Ok(ready) => u.ready = Some(ready),
                Err(_) if cancelled => u.note = Some(Note::Text("已取消下载")),
                Err(e) => u.note = Some(Note::Download(e)),
            }
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}
impl AppState {
    /// 所有窗口共用一个入口。WM_COPYDATA 可能在嵌套消息泵中回调，
    /// 不可在回调里借用 GPUI；与主线程的状态切换在同一同步操作中发布。
    pub fn restart_gate(&mut self, closed: bool) {
        #[cfg(windows)]
        crate::instance::RESTARTING.store(closed, Ordering::Release);
        self.updates.restarting = closed;
        self.notes.freeze(closed);
    }
}
impl WorkspaceWindow {
    pub fn view_update(&mut self, w: &mut Window, cx: &mut Cx) {
        if app(cx).updates.folder_only() {
            self.update_command(Action::Open, w, cx);
            if app(cx).updates.ready.is_some() {
                return;
            }
        }
        self.act(Cmd::About, w, cx);
    }

    pub fn update_command(&mut self, op: Action, w: &mut Window, cx: &mut Cx) {
        let a = state(cx);
        if a.updates.restarting {
            return;
        }
        if matches!(op, Action::Open | Action::Restart) && a.updates.recover_missing() {
            cx.refresh_windows();
            return;
        }
        match op {
            Action::AutoCheck => {
                a.config.check_updates = !a.config.check_updates;
                a.save();
            }
            Action::Source(s) if !a.updates.busy() => {
                let changed = a.config.update_source != s;
                a.config.update_source = s;
                if changed {
                    a.save();
                }
                let missing = a.updates.recover_missing();
                if missing || a.updates.ready.is_some() {
                    if let Some(offer) = &mut a.updates.offer {
                        offer.set_source(route(s));
                    }
                } else if changed {
                    a.updates = State::default();
                }
            }
            Action::Check => check(cx),
            Action::Download(full) => download(full, cx),
            Action::Cancel => {
                if let Some(f) = &a.updates.cancel {
                    f.store(true, Ordering::Relaxed);
                    a.updates.note = Some(Note::Text("正在停止下载…"));
                }
            }
            Action::Open => {
                if let Some(path) = a.updates.ready.as_ref().map(|r| r.path.clone()) {
                    cx.open_with_system(&path)
                }
            }
            Action::Restart if a.updates.ready.as_ref().is_some_and(|r| r.can_install) => {
                self.close_plan(save::Target::Update, w, cx)
            }
            _ => {}
        }
        cx.refresh_windows();
    }
    pub fn apply_update(&mut self, w: &mut Window, cx: &mut Cx) {
        // 退出回调执行时写者已停止，必须在排空设置前捕获所有窗口。
        let mut snapshots = Vec::new();
        if !self.settings_only && !self.parked {
            snapshots.push(self.session_snapshot(true, cx));
        }
        for h in cx
            .windows()
            .into_iter()
            .filter_map(|h| h.downcast::<WorkspaceWindow>())
        {
            if h.window_id() != w.window_handle().window_id()
                && let Ok(v) = h.read(cx)
                && !v.parked
            {
                snapshots.push(v.session_snapshot(app(cx).focused == Some(h.window_id()), cx));
            }
        }
        let a = state(cx);
        if !snapshots.is_empty() {
            a.record_windows(snapshots, true);
        }
        // 在用户处理未保存文档期间，更新目录也可能被移走。
        a.updates.recover_missing();
        let Some(ready) = a.updates.ready.clone() else {
            a.restart_gate(false);
            cx.refresh_windows();
            return;
        };

        let window = w.window_handle();

        let drain = a.writable().then(|| a.pause_settings());
        let restore = drain.is_some();
        a.updates.note = Some(Note::Text("正在准备更新并等待授权…"));
        let focused = w.focused(cx).unwrap_or_else(|| self.focus.clone());
        cx.refresh_windows();
        // 将 UAC 等待和大文件复制移入后台线程，避免 GPUI 主线程界面假死。
        let job = cx.background_spawn(async move {
            if let Some(drain) = drain {
                drain()?;
            }
            ready.restart()
        });
        cx.spawn(async move |_, cx| {
            let result = job.await;
            cx.update(|cx| {
                let a = state(cx);

                match result {
                    Ok(()) => cx.quit(),
                    Err(e) => {
                        a.restart_gate(false);

                        if restore {
                            a.resume_settings();
                        }
                        a.updates.restart_failed(e);
                        if restore {
                            AppState::observe_settings(cx);
                        }
                        let _ = window.update(cx, |_, w, cx| w.focus(&focused, cx));
                        cx.refresh_windows();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Note, Ready, State};
    use std::fs;

    #[test]
    fn valid_package_survives_refusal_but_missing_files_unlock_download() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("new");
        fs::create_dir(&path)?;
        for file in ["asako-view.exe", "pdfium.dll"] {
            fs::write(path.join(file), "data")?;
        }
        fs::write(temp.path().join("update.json"), "manifest")?;
        let ready = Ready {
            path: path.clone(),
            can_install: true,
        };
        let mut u = State {
            ready: Some(ready.clone()),
            ..Default::default()
        };
        u.restart_failed(asakoview_update::ApprovalFailed.into());
        assert!(u.ready.is_some() && matches!(u.note, Some(Note::Restart(_))));
        fs::remove_file(temp.path().join("update.json"))?;
        assert!(u.recover_missing());
        assert!(u.ready.is_none() && matches!(u.note, Some(Note::Text(_))));
        u.ready = Some(Ready {
            can_install: false,
            ..ready.clone()
        });
        assert!(u.folder_only() && !u.recover_missing());
        fs::remove_file(path.join("pdfium.dll"))?;
        assert!(u.recover_missing() && u.ready.is_none());
        fs::rename(&path, temp.path().join("moved"))?;
        u.ready = Some(ready);
        u.restart_failed(asakoview_update::ApprovalFailed.into());
        assert!(u.ready.is_none() && !u.busy());
        Ok(())
    }

    #[test]
    fn available_version_is_none_by_default() {
        let state = State::default();
        assert_eq!(state.available_version(), None);
        assert!(!state.busy());
    }
}
