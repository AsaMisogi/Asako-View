//! 更新任务在应用级共享。清单决定交付方式，当前设置决定传输线路；
//! 检查、重建、交付件复核与安装授权都在后台完成。
use super::*;
use asakoview_core::config::UpdateSource;
use asakoview_update::{
    Cancelled, DownloadChoice, InstallKind, InvalidPackage, Offer, Ready, ReadyKind, Source,
    UpdatePlan,
};
use diagnostics::UpdateIssue;
use std::sync::atomic::{AtomicBool, Ordering};
type Cx<'a> = Context<'a, WorkspaceWindow>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    AutoCheck,
    Source(UpdateSource),
    Check,
    Download(DownloadChoice),
    Cancel,
    Reveal,
    Restart,
    Redownload,
    Discard,
}

enum Note {
    Text(&'static str),
    Check(anyhow::Error),
    Download(anyhow::Error),
    Restart(anyhow::Error),
    Issue(UpdateIssue),
}
impl Note {
    // 不缓存翻译结果：从备份恢复语言或切换语言后，同一条错误仍可重绘。
    fn render(&self) -> String {
        match self {
            Self::Text(key) => tr(key).into(),
            Self::Issue(issue) => issue.label().into(),
            Self::Check(err) if err.is::<InvalidPackage>() => {
                tr("更新清单校验失败，请稍后重试或切换下载源。").into()
            }
            Self::Check(err) => {
                let e = diagnostics::reason(err);
                trf!("检查未完成：{e:#}", [e])
            }
            Self::Download(err) => {
                let e = diagnostics::reason(err);
                trf!("下载未完成：{e:#}", [e])
            }
            Self::Restart(err) => {
                let e = diagnostics::reason(err);
                trf!("更新准备失败：{e:#}", [e])
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullPackage {
    Setup,
    Portable,
    Manual,
}

/// UI 与进度条共用同一份报价。v1 只有便携 ZIP，即使运行在安装版也不能当作 Setup。
pub struct Plans {
    pub incremental: Option<u64>,
    pub full: FullPackage,
    pub full_bytes: u64,
}
impl Plans {
    pub fn for_offer(offer: &Offer) -> Self {
        match (
            offer.plan(DownloadChoice::Recommended),
            offer.plan(DownloadChoice::Full),
        ) {
            (Some(recommended), Some(full)) => Self::v2(recommended, full),
            _ => Self {
                incremental: offer.patch_size,
                full: if offer.kind == InstallKind::PortableWritable {
                    FullPackage::Portable
                } else {
                    FullPackage::Manual
                },
                full_bytes: offer.full_size,
            },
        }
    }

    fn v2(recommended: &UpdatePlan, full: &UpdatePlan) -> Self {
        Self {
            incremental: matches!(recommended, UpdatePlan::Incremental { .. })
                .then(|| recommended.bytes()),
            full: match full {
                UpdatePlan::FullSetup(_) => FullPackage::Setup,
                UpdatePlan::FullPortable(_) => FullPackage::Portable,
                UpdatePlan::ManualDownload(_) => FullPackage::Manual,
                UpdatePlan::Incremental { .. } => unreachable!("完整更新不应返回增量方案"),
            },
            full_bytes: full.bytes(),
        }
    }

    fn bytes(&self, choice: DownloadChoice) -> u64 {
        match choice {
            DownloadChoice::Recommended => self.incremental.unwrap_or(self.full_bytes),
            DownloadChoice::Full => self.full_bytes,
        }
    }
}

/// 不让视图接触 Ready.path（它是任务目录而非交付文件）。只有可供手动取用的
/// 文件才有 artifact，点击定位时还要再向底座复核，以防下载后用户移动或替换文件。
pub struct Delivery {
    ready: Ready,
    install: InstallKind,
    choice: DownloadChoice,
    pub artifact: Option<PathBuf>,
}
impl Delivery {
    fn checked(ready: Ready, install: InstallKind, choice: DownloadChoice) -> anyhow::Result<Self> {
        let artifact = ready.artifact_path()?;
        Ok(Self {
            ready,
            install,
            choice,
            artifact,
        })
    }

    pub fn restart_label(&self) -> Option<&'static str> {
        if !self.ready.can_install || self.ready.kind() == ReadyKind::ManualDownload {
            return None;
        }
        match self.install {
            InstallKind::Installed => Some(tr("重启并安装更新")),
            InstallKind::PortableWritable => Some(tr("退出并原位更新")),
            InstallKind::ManualOnly => None,
        }
    }

    pub fn reveal_label(&self) -> Option<&'static str> {
        self.artifact.as_ref()?;
        match self.ready.kind() {
            ReadyKind::FullSetup => Some(tr("在资源管理器中显示安装包")),
            ReadyKind::ManualDownload => Some(tr("在资源管理器中显示压缩包")),
            _ => None,
        }
    }

    pub fn manual_hint(&self) -> Option<&'static str> {
        (self.ready.kind() == ReadyKind::ManualDownload).then(|| manual_hint(self.install))
    }
}

pub fn manual_hint(install: InstallKind) -> &'static str {
    if install == InstallKind::Installed {
        tr("此版本未提供安装包。便携 ZIP 只能解压到其他目录，不能覆盖已安装的程序。")
    } else {
        tr("当前目录无法自动更新。请退出阅读器，将 ZIP 解压到可写目录；手动替换前请备份原文件。")
    }
}

pub struct Transfer {
    pub got: u64,
    pub total: u64,
    cancel: Arc<AtomicBool>,
}
impl Transfer {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

#[derive(Default)]
pub struct State {
    pub checking: bool,
    pub restarting: bool,
    pub revealing: bool,
    pub offer: Option<Arc<Offer>>,
    pub ready: Option<Delivery>,
    note: Option<Note>,
    pub transfer: Option<Transfer>,
}
impl State {
    pub fn note(&self) -> Option<String> {
        self.note.as_ref().map(Note::render)
    }

    pub fn reminder(&self) -> Option<(&'static str, String)> {
        let version = self.available_version()?;
        let action = tr("查看更新");
        Some((
            action,
            trf!("新版本 v{version} · {action}", [version, action]),
        ))
    }

    pub fn busy(&self) -> bool {
        self.checking || self.restarting || self.revealing || self.transfer.is_some()
    }

    pub fn available_version(&self) -> Option<&str> {
        self.offer.as_ref().map(|o| o.version.as_str())
    }

    fn begin_download(&mut self, total: u64) -> Arc<AtomicBool> {
        self.note = None;
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer = Some(Transfer {
            got: 0,
            total,
            cancel: cancel.clone(),
        });
        cancel
    }

    fn cancel(&mut self) {
        if let Some(t) = &self.transfer {
            t.cancel.store(true, Ordering::Release);
            self.note = Some(Note::Text("正在停止下载…"));
        }
    }

    fn finish_download(&mut self, result: anyhow::Result<Delivery>) {
        let Some(transfer) = self.transfer.take() else {
            return;
        };
        // 最后一次进度回调可能已通过，但 UI 仍显示 100% 并允许取消。
        // 在同一次主线程提交里先裁决取消，再接收后台结果，不能让迟到的 Ok 复活。
        if transfer.cancelled() || result.as_ref().is_err_and(|e| e.is::<Cancelled>()) {
            self.note = Some(Note::Text("已取消下载"));
            return;
        }
        match result {
            Ok(ready) => self.ready = Some(ready),
            Err(e) => {
                self.note = Some(match UpdateIssue::classify(&e, None) {
                    Some(issue) => Note::Issue(issue),
                    None => Note::Download(e),
                });
            }
        }
    }

    fn failed(&mut self, note: Note) {
        match note {
            Note::Issue(UpdateIssue::Invalid) => self.ready = None,
            Note::Issue(UpdateIssue::Consumed | UpdateIssue::InstallChanged) => {
                self.ready = None;
                self.offer = None;
            }
            _ => {}
        }
        self.note = Some(note);
    }

    pub fn restart_message(&self) -> &'static str {
        if self
            .ready
            .as_ref()
            .is_some_and(|d| d.install == InstallKind::PortableWritable)
        {
            tr("正在准备原位更新…")
        } else {
            tr("正在准备更新并等待授权…")
        }
    }
}

pub fn startup(cx: &mut Cx) {
    // 先给启动文件的首屏让路；2 秒后后台静默清理历史暂存目录，并按配置自动检查一次新版本。
    // 直接通过 AsyncApp 触发检查，避免用户在 2 秒内切换或关闭首个窗口导致本次检查被跳过。
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.background_spawn(async move {
            asakoview_update::cleanup_old_stages();
            // 原位升级不会重跑安装向导。在首屏之后同步旧图标，不触发默认应用确认。
            #[cfg(windows)]
            if let Err(e) = associations::upgrade_icons() {
                eprintln!("文件图标迁移失败：{e:#}");
            }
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
    if a.isolated() || a.updates.busy() || a.updates.ready.is_some() {
        return;
    }
    let source = a.update_source();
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
                Ok(Some(offer)) => updates.offer = Some(Arc::new(offer)),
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

fn download(choice: DownloadChoice, cx: &mut Cx) {
    let a = state(cx);
    if a.isolated() || a.updates.busy() || a.updates.ready.is_some() {
        return;
    }
    let Some(offer) = a.updates.offer.clone() else {
        return;
    };
    let source = a.update_source();
    let cancel = a
        .updates
        .begin_download(Plans::for_offer(&offer).bytes(choice));
    // 进度刷新限速；即使传输已到 100%，重建与校验的每次回调仍然读取取消标志。
    let (tx, rx) = async_channel::bounded(1);
    let job = cx.background_spawn(async move {
        let mut at = Instant::now();
        let mut complete = false;
        let ready =
            asakoview_update::download_with_source(&offer, choice, source, |got, total| {
                if cancel.load(Ordering::Acquire) {
                    return false;
                }
                if (got == total && !complete) || at.elapsed() >= Duration::from_millis(100) {
                    let _ = tx.force_send((got, total));
                    complete = got == total;
                    at = Instant::now();
                }
                true
            })?;
        Delivery::checked(ready, offer.kind, choice)
    });
    cx.spawn(async move |_, cx| {
        while let Ok((got, total)) = rx.recv().await {
            cx.update(|cx| {
                if let Some(t) = &mut state(cx).updates.transfer {
                    t.got = got;
                    t.total = total;
                    cx.refresh_windows();
                }
            });
        }
        let result = job.await;
        cx.update(|cx| {
            state(cx).updates.finish_download(result);
            cx.refresh_windows();
        });
    })
    .detach();
    cx.refresh_windows();
}

/// 只在后台检查终态回执，不把已执行的任务误作可重试的授权失败。
fn ready_error(ready: &Ready, e: anyhow::Error) -> Note {
    match UpdateIssue::classify(&e, Some(ready)) {
        Some(issue) => Note::Issue(issue),
        None => Note::Restart(e),
    }
}

fn reveal(ready: Ready, cx: &mut Cx) {
    let u = &mut state(cx).updates;
    u.revealing = true;
    u.note = Some(Note::Text("正在复核更新文件…"));
    let job = cx.background_spawn(async move {
        ready
            .artifact_path()
            .and_then(|path| path.ok_or_else(|| InvalidPackage.into()))
            .map_err(|e| ready_error(&ready, e))
    });
    cx.spawn(async move |_, cx| {
        let result = job.await;
        cx.update(|cx| {
            let u = &mut state(cx).updates;
            u.revealing = false;
            u.note = None;
            match result {
                Ok(path) => cx.reveal_path(&path),
                Err(note) => u.failed(note),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

impl AppState {
    // 设置、恢复默认值、导入备份都只更新配置。不要把检查时的线路锁进后续下载。
    pub(crate) fn update_source(&self) -> Source {
        match self.config.update_source {
            UpdateSource::Auto => Source::Auto,
            UpdateSource::Mirror => Source::Mirror,
            UpdateSource::GitHub => Source::GitHub,
        }
    }

    fn restore_after_failure(&mut self, restore_writer: bool, note: Note) {
        if restore_writer {
            self.resume_settings();
        }
        self.restart_gate(false);
        self.updates.failed(note);
    }

    /// 所有窗口共用一个入口。WM_COPYDATA 可能在嵌套消息泵中回调，
    /// 不可在回调里借用 GPUI；与主线程的状态切换在同一同步操作中发布。
    pub fn restart_gate(&mut self, closed: bool) {
        #[cfg(windows)]
        crate::instance::RESTARTING.store(closed, Ordering::Release);
        self.updates.restarting = closed;
        if closed {
            self.mods.cancel_logins();
        }
        self.notes.freeze(closed);
    }
}
impl WorkspaceWindow {
    pub fn update_command(&mut self, op: Action, w: &mut Window, cx: &mut Cx) {
        let a = state(cx);
        if a.updates.restarting {
            return;
        }
        match op {
            Action::AutoCheck => {
                a.config.check_updates = !a.config.check_updates;
                a.save();
            }
            Action::Cancel => a.updates.cancel(),
            _ if a.updates.busy() => return,
            Action::Source(s) => {
                if a.config.update_source != s {
                    a.config.update_source = s;
                    a.save();
                }
            }
            Action::Check => check(cx),
            Action::Download(choice) => download(choice, cx),
            Action::Redownload | Action::Discard => {
                // 只释放当前交付，保留清单以便改选方案。暂存清理由底座统一负责，
                // 不从公开文件路径向上推断可以递归删除的目录。
                if let Some(delivery) = a.updates.ready.take() {
                    a.updates.note = None;
                    if op == Action::Redownload {
                        download(delivery.choice, cx);
                    }
                }
            }
            Action::Reveal => {
                if let Some(d) = &a.updates.ready
                    && d.reveal_label().is_some()
                {
                    reveal(d.ready.clone(), cx);
                }
            }
            Action::Restart => {
                if let Some(d) = &a.updates.ready
                    && d.restart_label().is_some()
                {
                    self.pending_update = Some(d.ready.path.clone());
                    self.close_plan(save::Target::Update, w, cx);
                }
            }
        }
        cx.refresh_windows();
    }

    pub fn apply_update(&mut self, w: &mut Window, cx: &mut Cx) {
        // 保存确认可能跨越多帧。别窗若丢弃了原任务并重新下载，不能继承本次退出许可。
        let pending = self.pending_update.take();
        let Some(delivery) = app(cx)
            .updates
            .ready
            .as_ref()
            .filter(|d| Some(&d.ready.path) == pending.as_ref() && d.restart_label().is_some())
        else {
            state(cx).restart_gate(false);
            cx.refresh_windows();
            return;
        };
        let ready = delivery.ready.clone();
        let install = delivery.install;
        // ClosePlan 在询问未保存文档时会收起面板；取消授权后仍要看到更新结果。
        self.modal = Modal::Settings;
        self.settings_page = SettingsPage::About;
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
            a.record_closing_windows(snapshots, true);
        }
        let window = w.window_handle();
        let drain = a.writable().then(|| a.pause_settings());
        let restore = drain.is_some();
        a.updates.note = None;
        let focused = w.focused(cx).unwrap_or_else(|| self.focus.clone());
        cx.refresh_windows();

        // Ready::restart 内部复核交付内容，并等待助手或 Setup 完成授权与就绪握手。
        // 只在收到回执后退出；不在主线程探测安装身份、读取文件或等待 UAC。
        let job = cx.background_spawn(async move {
            if let Some(drain) = drain {
                drain().map_err(Note::Restart)?;
            }
            if asakoview_update::install_kind() != install {
                return Err(Note::Issue(UpdateIssue::InstallChanged));
            }
            ready.restart().map_err(|e| ready_error(&ready, e))
        });
        cx.spawn(async move |_, cx| {
            let result = job.await;
            cx.update(|cx| match result {
                Ok(()) => cx.quit(),
                Err(note) => {
                    // 恢复全局写入与 IPC 不依赖发起窗口是否仍然存在。
                    state(cx).restore_after_failure(restore, note);
                    if restore {
                        AppState::observe_settings(cx);
                    }
                    let _ = window.update(cx, |_, w, cx| {
                        w.activate_window();
                        w.focus(&focused, cx);
                    });
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_update::{
        ApprovalFailed, Asset, Blob, Full, HelperKind, Inventory, ManifestV2, Target, full_plan,
        plan,
        v2::{MANIFEST_V2, PURPOSE, setup_name},
    };
    use std::fs;

    /// 真正走底座的规划、封套解析和交付件校验。内容只用测试字节，绝不执行文件。
    fn manifest() -> ManifestV2 {
        let v = "9999.0.0";
        let repo = asakoview_update::RELEASES
            .strip_prefix("https://github.com/")
            .unwrap()
            .strip_suffix("/releases")
            .unwrap();
        let targets = ["asako-view.exe", "pdfium.dll", "PDFium/LICENSE"]
            .into_iter()
            .map(|role| Target {
                role: role.into(),
                blob: Blob::read(role.as_bytes()),
                archive: (role == "asako-view.exe").then(|| Asset {
                    filename: format!("AsakoView-v{v}-file-0.zip"),
                    blob: Blob::read(b"ab"),
                }),
            })
            .collect();
        ManifestV2 {
            schema: 2,
            purpose: PURPOSE.into(),
            repo: repo.into(),
            version: v.into(),
            full: Full {
                portable: Asset {
                    filename: format!("AsakoView-v{v}-win64.zip"),
                    blob: Blob::read(b"portable"),
                },
                setup: Some(Asset {
                    filename: setup_name(v),
                    blob: Blob::read(b"setup"),
                }),
            },
            targets,
            deltas: vec![],
            legacy_manifest: None,
        }
    }

    fn stage(root: &Path, install: InstallKind) -> anyhow::Result<(Ready, PathBuf)> {
        let m = manifest();
        fs::write(
            root.join(MANIFEST_V2),
            serde_json::to_vec(&serde_json::json!({
                "payload": serde_json::to_string(&m)?, "signature": ""
            }))?,
        )?;
        let (name, asset, data) = match install {
            InstallKind::Installed => ("setup", m.full.setup.unwrap(), "setup"),
            InstallKind::ManualOnly => ("manual", m.full.portable, "portable"),
            InstallKind::PortableWritable => ("portable", m.full.portable, "portable"),
        };
        let path = root.join(name);
        fs::create_dir(&path)?;
        let file = path.join(asset.filename);
        fs::write(&file, data)?;
        Ok((
            Ready {
                path,
                can_install: install != InstallKind::ManualOnly,
            },
            file,
        ))
    }

    #[test]
    fn separate_installer_zip_and_incremental_quotes() -> anyhow::Result<()> {
        let mut m = manifest();
        m.validate()?;
        let local = m
            .targets
            .iter()
            .skip(1)
            .map(|t| (t.role.clone(), t.blob.clone()))
            .collect::<Inventory>();
        for (kind, package, bytes, patch) in [
            (InstallKind::Installed, FullPackage::Setup, 5, Some(2)),
            (
                InstallKind::PortableWritable,
                FullPackage::Portable,
                8,
                Some(2),
            ),
            (InstallKind::ManualOnly, FullPackage::Manual, 8, None),
        ] {
            let recommended = plan(&m, kind, HelperKind::V2, &local);
            let plans = Plans::v2(&recommended, &full_plan(&m, kind));
            assert_eq!(plans.full, package);
            assert_eq!(plans.incremental, patch);
            assert_eq!(
                plans.bytes(DownloadChoice::Recommended),
                patch.unwrap_or(bytes)
            );
            assert_eq!(plans.bytes(DownloadChoice::Full), bytes);
        }
        m.full.setup = None;
        let full = full_plan(&m, InstallKind::Installed);
        assert_eq!(Plans::v2(&full, &full).full, FullPackage::Manual);
        Ok(())
    }

    #[test]
    fn setup_reveals_exact_installer_and_corruption_unlocks_download() -> anyhow::Result<()> {
        if asakoview_update::SIGNED {
            // 只有不带生产公钥的测试构建才允许读取无签名的合成清单。
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let (ready, file) = stage(tmp.path(), InstallKind::Installed)?;
        let d = Delivery::checked(ready.clone(), InstallKind::Installed, DownloadChoice::Full)?;
        assert_eq!(d.artifact.as_ref(), Some(&file));
        assert!(file.ends_with("AsakoView-v9999.0.0-Setup-x64.exe"));
        assert_eq!(d.reveal_label(), Some(tr("在资源管理器中显示安装包")));
        assert_eq!(d.restart_label(), Some(tr("重启并安装更新")));
        assert!(d.manual_hint().is_none());
        let mut u = State {
            ready: Some(d),
            ..Default::default()
        };
        fs::write(&file, "setuP")?;
        u.failed(ready_error(&ready, ready.artifact_path().unwrap_err()));
        assert!(matches!(u.note, Some(Note::Issue(UpdateIssue::Invalid))));
        assert!(u.ready.is_none() && !u.busy());
        fs::write(&file, "setup")?;
        u.begin_download(5);
        u.finish_download(Delivery::checked(
            ready,
            InstallKind::Installed,
            DownloadChoice::Full,
        ));
        assert!(u.ready.is_some() && u.note.is_none());
        Ok(())
    }

    #[test]
    fn manual_only_reveals_archive_and_never_offers_restart() -> anyhow::Result<()> {
        if asakoview_update::SIGNED {
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let kind = InstallKind::ManualOnly;
        let (ready, file) = stage(tmp.path(), kind)?;
        let d = Delivery::checked(ready, kind, DownloadChoice::Full)?;
        assert_eq!(d.artifact.as_ref(), Some(&file));
        assert_eq!(d.restart_label(), None);
        assert_eq!(d.reveal_label(), Some(tr("在资源管理器中显示压缩包")));
        assert!(d.manual_hint().unwrap().contains("ZIP"));
        assert_ne!(d.manual_hint(), Some(manual_hint(InstallKind::Installed)));
        Ok(())
    }

    #[test]
    fn portable_and_incremental_never_reveal_staged_reader() -> anyhow::Result<()> {
        for name in ["portable", "incremental", "legacy", "v1", "new"] {
            let ready = Ready {
                path: PathBuf::from(name),
                can_install: true,
            };
            let d = Delivery::checked(ready, InstallKind::PortableWritable, DownloadChoice::Full)?;
            assert!(d.artifact.is_none() && d.reveal_label().is_none());
            assert_eq!(d.restart_label(), Some(tr("退出并原位更新")));
        }
        let d = Delivery::checked(
            Ready {
                path: "incremental".into(),
                can_install: true,
            },
            InstallKind::Installed,
            DownloadChoice::Recommended,
        )?;
        assert_eq!(d.restart_label(), Some(tr("重启并安装更新")));
        assert!(d.reveal_label().is_none());
        Ok(())
    }

    #[test]
    fn cancel_at_100_percent_wins_even_over_a_late_success() -> anyhow::Result<()> {
        let mut u = State::default();
        assert_eq!(u.available_version(), None);
        let flag = u.begin_download(8);
        u.transfer.as_mut().unwrap().got = 8;
        u.cancel();
        assert!(flag.load(Ordering::Acquire) && u.busy());
        let tmp = tempfile::tempdir()?;
        let kind = InstallKind::PortableWritable;
        let (ready, _) = stage(tmp.path(), kind)?;
        u.finish_download(Delivery::checked(ready, kind, DownloadChoice::Full));
        assert!(u.ready.is_none() && !u.busy());
        assert_eq!(u.note().as_deref(), Some(tr("已取消下载")));
        u.begin_download(8);
        u.finish_download(Err(Cancelled.into()));
        assert!(u.ready.is_none() && !u.busy());
        assert_eq!(u.note().as_deref(), Some(tr("已取消下载")));
        Ok(())
    }

    #[test]
    fn locked_file_is_retryable_but_consumed_task_is_not() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (ready, _) = stage(tmp.path(), InstallKind::Installed)?;
        let mut u = State {
            ready: Some(Delivery {
                ready: ready.clone(),
                install: InstallKind::Installed,
                choice: DownloadChoice::Full,
                artifact: None,
            }),
            ..Default::default()
        };
        for code in [32, 33] {
            let e =
                anyhow::Error::new(std::io::Error::from_raw_os_error(code)).context(InvalidPackage);
            u.failed(ready_error(&ready, e));
            assert!(matches!(u.note, Some(Note::Issue(UpdateIssue::InUse))));
            assert!(u.ready.is_some());
        }
        fs::write(tmp.path().join("started"), "")?;
        u.failed(ready_error(&ready, ready.artifact_path().unwrap_err()));
        assert!(matches!(u.note, Some(Note::Issue(UpdateIssue::Consumed))));
        assert!(u.ready.is_none() && !u.busy());
        Ok(())
    }

    #[test]
    fn refusal_restores_settings_gate_and_retry() -> anyhow::Result<()> {
        // IPC 闸门是进程全局量，隔离此场景，避免影响并行的 instance 测试。
        if std::env::var_os("ASAKOVIEW_TEST_UPDATE_REFUSAL").is_none() {
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "updates::tests::refusal_restores_settings_gate_and_retry",
                ])
                .env("ASAKOVIEW_TEST_UPDATE_REFUSAL", "1")
                .status()?;
            anyhow::ensure!(status.success());
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let settings = tmp.path().join("settings.toml");
        let (ready, file) = stage(tmp.path(), InstallKind::Installed)?;
        let mut a = AppState::new(true);
        a.smoke_writer(settings.clone());
        a.updates.ready = Some(Delivery {
            ready: ready.clone(),
            install: InstallKind::Installed,
            choice: DownloadChoice::Full,
            artifact: Some(file),
        });
        a.restart_gate(true);
        a.pause_settings()()?;
        assert!(a.blocked() && !a.writable());
        a.restore_after_failure(true, ready_error(&ready, ApprovalFailed.into()));
        assert!(a.writable() && !a.blocked());
        assert!(a.updates.ready.as_ref().unwrap().restart_label().is_some());
        assert!(matches!(
            a.updates.note,
            Some(Note::Issue(UpdateIssue::Approval))
        ));
        a.notes
            .commit(&test_session(), annotations::Annotate::Undo, None, None)?;
        a.config.update_source = UpdateSource::GitHub;
        a.pause_writers()()?;
        assert_eq!(
            AppConfig::load(&settings)?.update_source,
            UpdateSource::GitHub
        );
        Ok(())
    }

    #[test]
    fn each_download_reads_the_current_source() {
        let mut a = AppState::new(true);
        for (pref, source) in [
            (UpdateSource::Mirror, Source::Mirror),
            (UpdateSource::GitHub, Source::GitHub),
            (UpdateSource::Auto, Source::Auto),
        ] {
            a.config.update_source = pref;
            assert_eq!(a.update_source(), source);
        }
    }
}
