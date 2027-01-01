//! 原生选择器与备份事务。校验、压缩、排空单写者均在后台；仅成功导入才更换内存数据。
use super::*;
use anyhow::{Result, ensure};
use asakoview_core::storage::{self, BackupManifest, ImportResult};

fn suggested_name() -> String {
    #[cfg(windows)]
    {
        let mut date = windows_sys::Win32::Foundation::SYSTEMTIME::default();
        // SAFETY: GetLocalTime 同步填充一个完整的 SYSTEMTIME，不保留指针。
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut date) };
        format!(
            "AsakoView-backup-{:04}{:02}{:02}.asakoviewbak",
            date.wYear, date.wMonth, date.wDay
        )
    }
    #[cfg(not(windows))]
    "AsakoView-backup.asakoviewbak".into()
}
enum Job {
    Export(PathBuf),
    Import(tempfile::NamedTempFile),
}
fn annotation_summary(m: &BackupManifest) -> String {
    match m.flow_books {
        Some(count) => trf!("分页标注 {} 本 · 流式标注 {} 本", m.annotation_books, count),
        None => trf!("分页标注 {} 本 · 保留本机流式标注", m.annotation_books),
    }
}
fn inspect(source: PathBuf) -> Result<(Job, String)> {
    // 先校验源文件体积上限，避免误选超大文件时直接拷贝撑爆系统临时盘。
    ensure!(
        std::fs::metadata(&source)?.len() <= 512 * 1024 * 1024,
        FileIssue::BackupSize
    );
    // 确认后导入刚才验过的副本，避免共享盘上的同名文件在弹窗期间被替换。
    let file = tempfile::Builder::new()
        .suffix(".asakoviewbak")
        .tempfile()?;
    std::fs::copy(&source, file.path())?;
    let m = storage::inspect_backup(file.path())?;
    // v1 清单统计的是文件而非包。只统计插件根下一级的 plugin.toml。
    let zip = zip::ZipArchive::new(file.reopen()?)?;
    let packages = zip
        .file_names()
        .flatten()
        .filter(|n| {
            matches!(
                n.split('/').collect::<Vec<_>>().as_slice(),
                ["plugins", _, "plugin.toml"]
            )
        })
        .count();
    let detail = trf!(
        "{}\n{} · {} 个插件（{} 个文件）\n将用备份替换对应的设置、标注和用户插件。导入前会在 backups 目录自动保存回滚备份。插件可执行本机命令，请确认来源可信。",
        source.display(),
        annotation_summary(&m),
        packages,
        m.plugin_files
    );
    Ok((Job::Import(file), detail))
}
fn export_path(mut path: PathBuf) -> Result<Job> {
    if path.extension().is_none() {
        path.set_extension("asakoviewbak");
        ensure!(!path.try_exists()?, tr("同名备份已存在，请指定完整文件名"));
    }
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("asakoviewbak")),
        tr("请使用 .asakoviewbak 扩展名")
    );
    Ok(Job::Export(path))
}
fn run(job: Job) -> Result<(BackupManifest, Option<ImportResult>)> {
    match job {
        Job::Import(file) => {
            let data = storage::import_backup(file.path())?;
            Ok((data.manifest.clone(), Some(data)))
        }
        Job::Export(path) => Ok((storage::export_backup(&path)?, None)),
    }
}
impl AppState {
    fn apply_restore(&mut self, r: ImportResult) -> anyhow::Result<()> {
        let mut config = r.config;
        *self.settings_base.lock().unwrap() = config.clone();
        Self::normalize(&mut config);
        // 开机启动以本机注册表为准；导入别台机器的配置不能偷偷开启登录启动。
        config.autostart = self.config.autostart;
        config.autostart_minimized = self.config.autostart_minimized;
        self.config = config;
        keymap::sync(&self.config);
        self.routing.reconcile(&self.config);
        self.notes = annotations::Notes::restored(r.notebook);
        if r.manifest.flow_books.is_some() {
            self.restore_flow();
        }
        self.invalidate_fonts();
        for entry in self.sessions.values_mut() {
            let c = self.config.prefs(self.routing.scope(entry.owner));
            // 导入是显式替换配置的边界，分别按恢复后的 owner 重新套用面板初值。
            if let Some(p) = entry.picture_mut() {
                p.init_panels(&c.pictures);
            }
            if let Some(t) = entry.text_mut() {
                t.init_format_bar(c);
            }
            let Some(s) = entry.pdf_mut() else { continue };
            if let Some(deck) = s.deck.as_mut() {
                deck.restore_notes(c.presentation_notes_open);
            }
            s.free_anchor = c.free_zoom_anchor;
            s.arrange(c);
            s.gap(c.page_gap);
            s.invalidate_content();
        }
        self.sync_document_zoom();
        self.refresh_language()
    }
}
impl WorkspaceWindow {
    pub fn choose_backup(&mut self, import: bool, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).isolated() {
            return;
        }
        let dialog = if import {
            let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(tr("选择 AsakoView 备份").into()),
            });
            cx.spawn_in(w, async move |_, cx| -> Result<Option<Job>> {
                let Some(path) = picker.await??.and_then(|mut f| f.pop()) else {
                    return Ok(None);
                };
                let (job, detail) = cx.background_spawn(async move { inspect(path) }).await?;
                let answer = cx
                    .update(|w, cx| {
                        w.prompt(
                            gpui::PromptLevel::Warning,
                            tr("导入此备份并替换用户数据？"),
                            Some(&detail),
                            &[tr("取消"), tr("导入备份")],
                            cx,
                        )
                    })?
                    .await?;
                Ok((answer == 1).then_some(job))
            })
        } else {
            let dir = std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_default();
            let picker = cx.prompt_for_new_path(&dir, Some(&suggested_name()));
            cx.spawn_in(w, async move |_, _| -> Result<Option<Job>> {
                picker.await??.map(export_path).transpose()
            })
        };
        cx.spawn_in(w, async move |this, cx| {
            let choice = dialog.await;
            let _ = this.update_in(cx, |this, w, cx| match choice {
                Ok(Some(job)) => this.start_backup(job, w, cx),
                Err(e) => {
                    let e = diagnostics::reason(&e);
                    this.notify(trf!("无法准备备份：{e:#}", [e]), cx)
                }
                Ok(None) => {}
            });
        })
        .detach();
    }
    fn start_backup(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let a = app(cx);
        if a.blocked() || !a.writable() {
            return self.notify(tr("数据目录不可写或正在备份，请检查后重试"), cx);
        }
        if a.sessions.values().any(TabEntry::flow_dirty) {
            return self.notify(tr("请先保存或放弃电子书备注草稿"), cx);
        }
        if !a.notes.edits.is_empty()
            || a.mods.loading
            || !a.mods.running.is_empty()
            || !a.writing.is_empty()
            || a.notes.busy()
        {
            return self.notify(tr("请先等待文档保存、插件运行或扫描结束"), cx);
        }
        // 工作期间禁止其他窗口继续写。启动前捕获所有打开窗口的进度，保留活动项优先级。
        if self.loading > 0
            || self.drag.is_some()
            || self.closing.is_some()
            || self.transferring.is_some()
        {
            return self.notify(tr("请等待当前文档操作完成"), cx);
        }
        let mut windows = Vec::new();
        if !self.settings_only {
            windows.push(self.session_snapshot(true, cx));
        }
        for h in cx
            .windows()
            .into_iter()
            .filter_map(|h| h.downcast::<Self>())
            .filter(|h| h.window_id() != w.window_handle().window_id())
        {
            if let Ok(v) = h.read(cx) {
                if v.loading > 0
                    || v.drag.is_some()
                    || v.closing.is_some()
                    || v.transferring.is_some()
                    || matches!(v.modal, Modal::Note(_) | Modal::FlowNote(_))
                {
                    return self.notify(tr("请先完成其他窗口的操作或等待文档打开"), cx);
                }
                windows.push(v.session_snapshot(
                    self.settings_only && Some(h.window_id()) == app(cx).focused,
                    cx,
                ));
            }
        }
        let a = state(cx);
        a.record_windows(windows, true);
        let drain = a.pause_writers();
        cx.refresh_windows();
        let work = cx.background_spawn(async move {
            drain()?;
            run(job)
        });
        // 事务属于全局 AppState，即使发起窗口已被系统回收，也必须恢复写者。
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let mut rebound = HashSet::new();
            let mut failure = None;
            if let Ok((_, Some(data))) = &result {
                let jobs = cx.update(|cx| {
                    let a = app(cx);
                    let mut jobs = Vec::new();
                    for s in a.sessions.values().filter_map(TabEntry::pdf) {
                        let path = &s.meta.path;
                        let layer = data.notebook.layers.get(path).cloned();
                        if a.notes.layer(path) != layer
                            && rebound.insert(s.meta.id)
                            && let Some(engine) = &a.engine
                        {
                            jobs.push(engine.rebind(s.meta.id, layer));
                        }
                    }
                    jobs
                });
                for job in jobs {
                    if let Err(e) = job
                        .recv()
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|r| r)
                    {
                        failure = Some(e);
                    }
                }
            }
            cx.update(|cx| {
                let mut reload = false;
                let msg = match result {
                    Err(e) => {
                        let e = diagnostics::reason(&e);
                        trf!("备份操作失败：{e:#}", [e])
                    }
                    Ok((m, data)) => {
                        let title = if let Some(data) = data {
                            reload = true;
                            match state(cx).apply_restore(data) {
                                Ok(()) => tr("已导入，回滚副本已存入 backups").to_owned(),
                                Err(e) => format!("{} · {e}", tr("已导入，回滚副本已存入 backups")),
                            }
                        } else {
                            tr("已导出备份").to_owned()
                        };
                        trf!(
                            "{title} · {} · {} 个插件文件",
                            [title],
                            annotation_summary(&m),
                            m.plugin_files
                        )
                    }
                };
                state(cx).resume_writers();
                AppState::observe_writers(cx);
                if reload {
                    for h in cx
                        .windows()
                        .into_iter()
                        .filter_map(|h| h.downcast::<WorkspaceWindow>())
                    {
                        let _ = h.update(cx, |view, _, cx| {
                            view.init_window_panels(cx);
                            for id in view.nav.tabs.clone() {
                                view.init_reader_fold(id, cx);
                            }
                        });
                    }
                    let a = state(cx);
                    a.cache.dirty = true;
                    let mut removed = a
                        .cache
                        .lru
                        .remove_where(|k| rebound.contains(&k.0.document));
                    let target = a.config.cache_limit_mb << 20;
                    protect_cache(a, target, None);
                    removed.extend(a.cache.lru.set_budget(target));
                    release(removed, None, cx);
                    picture::trim_parked(app(cx).config.cache_limit_mb, cx);
                    state(cx).mods.catalog = Default::default();
                    mods::reload(cx);
                }
                let msg = if let Some(e) = failure {
                    trf!("已恢复备份，请重新打开未刷新的文档：{e}", [e])
                } else {
                    msg
                };
                let _ = this.update(cx, |this, cx| this.notify(msg, cx));
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asakoview_core::annotation::{Annotation, Color, Mark, Notebook};
    use std::fs;

    /// 子进程独占 APPDATA，不在多线程测试进程里改环境，也不访问开发者的真实笔记。
    #[test]
    fn backup_writer_roundtrip() -> Result<()> {
        let Some(base) = std::env::var_os("ASAKOVIEW_TEST_BACKUP_ROOT") else {
            let d = tempfile::Builder::new()
                .prefix("asakoview-backup-test-")
                .tempdir()?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "backup::tests::backup_writer_roundtrip",
                    "--nocapture",
                ])
                .env("ASAKOVIEW_TEST_BACKUP_ROOT", d.path())
                .env("APPDATA", d.path())
                .env("XDG_DATA_HOME", d.path())
                .status()?;
            ensure!(status.success(), "隔离备份测试失败");
            return Ok(());
        };
        let base = PathBuf::from(base);
        ensure!(
            base.parent() == Some(std::env::temp_dir().as_path())
                && base
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("asakoview-backup-test-")
        );
        let root = storage::data_dir()?;
        ensure!(root == base.join("AsakoView") && !root.exists());
        let mut a = AppState::new(false);
        i18n::apply(config::Language::ZhHans);
        let s = test_session();
        let plugin = root.join("plugins/演示");
        fs::create_dir_all(&plugin)?;
        fs::write(plugin.join("plugin.toml"), "id='demo'")?;
        fs::write(plugin.join("main.rhai"), "fn test(){}")?;
        let path = base.join(suggested_name());
        a.config.language = config::Language::Ja;
        a.config.add_workspace("书桌", vec![]);
        a.config
            .set_leaf(None, "show_toolbar_collapse_button", false)?;
        a.config
            .set_leaf(Some("书桌"), "show_hud_collapse_button", false)?;
        a.config
            .set_leaf(Some("书桌"), "pictures.classic_bar_folded", true)?;
        a.config.update_source = config::UpdateSource::GitHub;
        let custom =
            config::CustomTheme::new("备份主题".into(), themes()[0].light, themes()[1].dark);
        a.config.custom_themes.push(custom.clone());
        let mut preset = a.config.paper(PaperId::Green).unwrap();
        preset.id = PaperId::fresh();
        a.config.paper_presets.push(preset.clone());
        a.config.paper_preset = PaperChoice::Preset(preset.id);
        a.config.theme_id = "sepia".into();
        a.config.fonts.heading_font = "示例标题".into();
        a.notes.commit(
            &s,
            annotations::Annotate::Save,
            None,
            Some(Annotation {
                id: 0,
                page: 0,
                color: Color::Rose,
                mark: Mark::Ink {
                    width: 1.,
                    strokes: vec![vec![(0., 0.), (0.5, 0.5)]],
                },
            }),
        )?;
        let job = export_path(path.with_extension(""))?;
        a.pause_writers()()?;
        let (manifest, _) = run(job)?;
        assert_eq!((manifest.plugin_files, manifest.annotation_books), (2, 1));
        a.resume_writers();
        assert!(export_path(path.with_extension("")).is_err());
        assert_eq!(path.extension().unwrap(), "asakoviewbak");
        // 旧包与新包的 v1 清单相同：导入按内容识别，不需要用户改名。
        let legacy = path.with_extension("asakobak");
        fs::copy(&path, &legacy)?;
        let (job, summary) = inspect(legacy.clone())?;
        assert!(summary.contains("分页标注 1 本 · 流式标注 0 本 · 1 个插件（2 个文件）"));
        // 确认后原包被改动，导入仍只能使用刚才展示的内容。
        fs::write(&legacy, "not a zip")?;
        assert!(inspect(legacy).is_err());
        a.config.language = config::Language::ZhHans;
        a.config.update_source = config::UpdateSource::Mirror;
        assert_eq!(a.update_source(), asakoview_update::Source::Mirror);
        a.config.custom_themes.clear();
        a.config.remove_paper(preset.id)?;
        a.config.theme_id = "paper".into();
        a.config.fonts.heading_font.clear();
        a.config
            .set_leaf(None, "show_toolbar_collapse_button", true)?;
        a.config.revert_all_overrides(Some("书桌"))?;
        a.notes
            .commit(&s, annotations::Annotate::Undo, None, None)?;
        fs::write(plugin.join("main.rhai"), "modified")?;
        a.pause_writers()()?;
        let (_, restored) = run(job)?;
        let r = restored.unwrap();
        let rollback = r.rollback_path.clone();
        a.apply_restore(r)?;
        let restored = a.config.prefs(Some("书桌"));
        assert!(!restored.show_toolbar_collapse_button && !restored.show_hud_collapse_button);
        assert!(a.config.show_hud_collapse_button && restored.pictures.classic_bar_folded);
        assert_eq!(a.update_source(), asakoview_update::Source::GitHub);
        assert_eq!(i18n::column(), 3);
        a.resume_writers();
        assert_eq!(a.config.custom_themes, [custom.clone()]);
        assert_eq!(a.config.paper_preset, PaperChoice::Preset(preset.id));
        assert_eq!(a.config.paper_presets, [preset]);
        assert!(
            a.mods
                .themes
                .iter()
                .any(|f| f.id == custom.id && f.dark == custom.dark)
        );
        assert_eq!(a.config.theme_id, "sepia");
        assert_eq!(a.config.fonts.heading_font, "示例标题");
        assert_eq!(a.notes.list(&s.meta).len(), 1);
        assert_eq!(fs::read_to_string(plugin.join("main.rhai"))?, "fn test(){}");
        assert!(a.writable() && !a.backup_busy);
        a.config.bars_collapsed = true;
        a.pause_writers()()?;
        assert!(AppConfig::load(&storage::settings_path()?)?.bars_collapsed);
        assert_eq!(
            Notebook::load(&storage::annotations_path()?)?.books[&s.meta.path].len(),
            1
        );
        assert_eq!(rollback.extension().unwrap(), "asakoviewbak");
        let before = storage::import_backup(&rollback)?;
        assert_eq!(before.config.theme_id, "paper");
        assert!(before.notebook.books[&s.meta.path].is_empty());
        assert_eq!(fs::read_to_string(plugin.join("main.rhai"))?, "modified");
        // 恢复后再次冷启动，错误设置不可被默认值覆盖。
        let settings = storage::settings_path()?;
        fs::write(&settings, "language = [")?;
        let broken = AppState::new(false);
        assert!(!broken.writable() && broken.warning.is_some());
        broken.save();
        assert_eq!(fs::read_to_string(settings)?, "language = [");
        Ok(())
    }
}
