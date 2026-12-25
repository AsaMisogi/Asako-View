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
#[derive(Default)]
pub struct State {
    pub checking: bool,
    pub restarting: bool,
    pub offer: Option<Offer>,
    pub ready: Option<Ready>,
    pub note: String,
    pub transfer: Option<(u64, u64)>,
    cancel: Option<Arc<AtomicBool>>,
}
impl State {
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
            if a.config.check_updates && a.updates.note.is_empty() && a.updates.offer.is_none() {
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
    let source = match a.config.update_source {
        UpdateSource::Auto => Source::Auto,
        UpdateSource::Mirror => Source::Mirror,
        UpdateSource::GitHub => Source::GitHub,
    };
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
                Ok(None) => updates.note = tr("已是最新版本").into(),
                Err(e) if e.to_string() == "暂未找到公开发行包" => {
                    updates.note = tr("仓库尚未公开或没有正式发行版").into()
                }
                Err(e) => updates.note = trf!("检查未完成：{e:#}", [e]),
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
    a.updates.note.clear();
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
                Err(_) if cancelled => u.note = tr("已取消下载").into(),
                Err(e) => u.note = trf!("下载未完成：{e:#}", [e]),
            }
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}
impl WorkspaceWindow {
    pub fn update_command(&mut self, op: Action, w: &mut Window, cx: &mut Cx) {
        let a = state(cx);
        match op {
            Action::AutoCheck => {
                a.config.check_updates = !a.config.check_updates;
                a.save();
            }
            Action::Source(s) if !a.updates.busy() && a.config.update_source != s => {
                a.config.update_source = s;
                a.save();
                if a.updates.ready.is_none() {
                    a.updates = State::default();
                }
            }
            Action::Check => check(cx),
            Action::Download(full) => download(full, cx),
            Action::Cancel => {
                if let Some(f) = &a.updates.cancel {
                    f.store(true, Ordering::Relaxed);
                    a.updates.note = tr("正在停止下载…").into();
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
    pub fn apply_update(&mut self, cx: &mut Cx) {
        let a = state(cx);
        if a.notes.busy() {
            return self.notify(tr(annotations::WRITING), cx);
        }
        if !a.writing.is_empty() || a.backup_busy {
            self.notify(tr("请等文件保存完成后再重启更新"), cx);
            return;
        }
        if a.updates.restarting {
            return;
        }
        let Some(ready) = a.updates.ready.as_ref().map(|r| Ready {
            path: r.path.clone(),
            can_install: r.can_install,
        }) else {
            return;
        };
        a.updates.restarting = true;
        a.updates.note = tr("正在准备更新并等待授权…").into();
        cx.refresh_windows();
        // 将 UAC 等待和大文件复制移入后台线程，避免 GPUI 主线程界面假死。
        let job = cx.background_spawn(async move { ready.restart() });
        cx.spawn(async move |_, cx| {
            let result = job.await;
            cx.update(|cx| {
                let a = state(cx);
                a.updates.restarting = false;
                match result {
                    Ok(()) => cx.quit(),
                    Err(e) => {
                        a.updates.note = if e.is::<asakoview_update::ApprovalFailed>() {
                            tr("未获更新授权或安装文件验证失败，阅读器保持打开").into()
                        } else {
                            trf!("更新助手启动失败：{e:#}", [e])
                        };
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
    use super::State;

    #[test]
    fn available_version_is_none_by_default() {
        let state = State::default();
        assert_eq!(state.available_version(), None);
        assert!(!state.busy());
    }
}
