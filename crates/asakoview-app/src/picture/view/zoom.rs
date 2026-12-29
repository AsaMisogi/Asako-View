//! 所有离散缩放共用这条路径。设置只改偏好，看图操作按范围更新偏好或单图记忆；
//! 两者最终都按每个标签自己的宿主重新解析，不能把设置窗当成阅读窗。
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Policy {
    scope: PictureZoomScope,
    default: PictureZoomMode,
    mode: PictureZoomMode,
}

impl Policy {
    fn resolve(config: &AppConfig, prefs: &PicturePrefs, key: Option<&Path>) -> Self {
        let default = prefs.default_zoom_mode;
        let scope = prefs.zoom_mode_scope;
        let mode = match scope {
            PictureZoomScope::Global => default,
            PictureZoomScope::PerImage => {
                key.and_then(|k| config.picture_zoom(k)).unwrap_or(default)
            }
        };
        Self {
            scope,
            default,
            mode,
        }
    }
}

impl Camera {
    pub(super) fn apply_policy(&mut self, policy: Policy, force: bool, anchor: Option<XY>) {
        let old = self.policy.replace(policy);
        // 单图已明确选过模式时，修改默认值不能打断这张图的自由平移或缩放。
        if !force && old.is_some_and(|p| p.scope == policy.scope && p.mode == policy.mode) {
            return;
        }
        match policy.mode {
            PictureZoomMode::FitWindow => self.fit(false),
            PictureZoomMode::FitWidth => self.fit(true),
            PictureZoomMode::ActualSize => self.actual(anchor),
        }
    }

    fn open_file(&mut self, policy: Policy, keep_free: bool) {
        // 适宽等模式要按新尺寸重新计算，不能沿用上一张的数值倍率。
        // 连续快速翻页时可能尚未 arrange，因此只保留倍率，不沿用坐标、动画或旧尺寸。
        let free = keep_free && self.mode == Fit::Free && self.zoom > 0.;
        let zoom = self.zoom;
        *self = Self::default();
        self.apply_policy(policy, true, None);
        if free {
            self.absolute(zoom);
        }
    }
}

impl Picture {
    pub(crate) fn free_camera(&self) -> bool {
        self.camera.mode == Fit::Free
    }
}

impl TabEntry {
    fn has_picture_camera(&self) -> bool {
        match &self.content {
            TabContent::Picture(p) => !p.editor.detached,
            TabContent::Text(s) => s.file.borrow().rich == RichViewKind::Svg,
            _ => false,
        }
    }

    pub(crate) fn picture_zoom_active(&self, cmd: Cmd) -> bool {
        self.has_picture_camera()
            && self.text().is_none_or(|s| s.mode == ViewMode::Reading)
            && camera(self).active(cmd)
    }

    fn zoom_key(&self, scope: PictureZoomScope) -> Option<PathBuf> {
        // 双页始终使用主路径；在线图集的临时页号跨章节不唯一，不能充当用户文件路径。
        if scope != PictureZoomScope::PerImage {
            return None;
        }
        self.path().map(|path| file_key(&path))
    }
}

impl AppState {
    /// 初次打开、顺序翻图、进度条跳转和删除后的接替图片都走这里。
    pub(crate) fn open_picture_zoom(&mut self, id: TabId, switching: bool) {
        let entry = self.sessions.get_mut(&id).unwrap();
        if !entry.has_picture_camera() {
            return;
        }
        let prefs = &self.config.prefs(self.routing.scope(entry.owner)).pictures;
        let key = entry.zoom_key(prefs.zoom_mode_scope);
        let policy = Policy::resolve(&self.config, prefs, key.as_deref());
        camera_mut(entry).open_file(policy, switching && prefs.keep_file_zoom);
        if key.is_some_and(|k| self.config.touch_picture_zoom(&k)) {
            self.save();
        }
    }

    /// 设置改动、工作区还原和备份导入都要立即更新后台标签，不能等下次翻图才生效。
    pub(crate) fn sync_picture_zoom(&mut self) {
        self.propagate_zoom(None, None);
    }

    fn propagate_zoom(&mut self, source: Option<TabId>, anchor: Option<XY>) {
        let origin = source.map(|id| self.routing.scope(self.sessions[&id].owner));
        for (&id, entry) in &mut self.sessions {
            if !entry.has_picture_camera() {
                continue;
            }
            let name = self.routing.scope(entry.owner);
            let prefs = &self.config.prefs(name).pictures;
            let key = entry.zoom_key(prefs.zoom_mode_scope);
            let policy = Policy::resolve(&self.config, prefs, key.as_deref());
            // 再点一次当前默认模式也要退出自由缩放；其余工作区仅响应有效值变化。
            let direct = Some(id) == source;
            let force =
                direct || (origin == Some(name) && policy.scope == PictureZoomScope::Global);
            camera_mut(entry).apply_policy(policy, force, if direct { anchor } else { None });
        }
    }

    fn choose_zoom(&mut self, id: TabId, cmd: Cmd, anchor: Option<XY>) -> anyhow::Result<()> {
        let mode = match cmd {
            Cmd::Fit(false) => PictureZoomMode::FitWindow,
            Cmd::Fit(true) => PictureZoomMode::FitWidth,
            Cmd::Zoom(1.) => PictureZoomMode::ActualSize,
            _ => unreachable!("仅离散缩放可以持久化"),
        };
        let entry = &self.sessions[&id];
        let name = self.routing.scope(entry.owner);
        let scope = self.config.prefs(name).pictures.zoom_mode_scope;
        match scope {
            PictureZoomScope::Global => {
                self.config
                    .set_leaf(name, "pictures.default_zoom_mode", mode)?;
            }
            PictureZoomScope::PerImage => {
                if let Some(key) = entry.zoom_key(scope) {
                    self.config.remember_picture_zoom(key, mode);
                } else {
                    // 无稳定路径时仍可使用命令，但只影响当前视图，不写默认值。
                    let prefs = &self.config.prefs(name).pictures;
                    let mut policy = Policy::resolve(&self.config, prefs, None);
                    policy.mode = mode;
                    camera_mut(self.sessions.get_mut(&id).unwrap())
                        .apply_policy(policy, true, anchor);
                    return Ok(());
                }
            }
        }
        self.propagate_zoom(Some(id), anchor);
        self.save();
        Ok(())
    }
}

impl WorkspaceWindow {
    pub(in crate::picture) fn choose_picture_zoom(
        &mut self,
        id: TabId,
        cmd: Cmd,
        anchor: Option<XY>,
        cx: &mut Cx,
    ) {
        if let Err(e) = state(cx).choose_zoom(id, cmd, anchor) {
            return self.notify(e.to_string(), cx);
        }
        cx.refresh_windows();
    }
}

/// 标签可以被拖到另一工作区。日常重画只比较两项枚举，不查表、不规范化路径、不写盘。
pub(super) fn ensure_policy(id: TabId, cx: &mut App) {
    let a = app(cx);
    let entry = tab(cx, id);
    let prefs = &a.config.prefs(a.routing.scope(entry.owner)).pictures;
    if camera(entry)
        .policy
        .is_none_or(|p| p.scope != prefs.zoom_mode_scope || p.default != prefs.default_zoom_mode)
    {
        let key = entry.zoom_key(prefs.zoom_mode_scope);
        let policy = Policy::resolve(&a.config, prefs, key.as_deref());
        camera_mut(tab_mut(cx, id)).apply_policy(policy, false, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PictureZoomMode::*;
    use std::{cell::RefCell, rc::Rc};

    // SVG 与位图共用真实的 AppState 命令、相机和路径解析，无需启动 GPUI 消息循环。
    fn add(a: &mut AppState, dir: &Path, id: TabId) -> anyhow::Result<()> {
        let path = dir.join(format!("{id}.svg"));
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="800" height="1200"/>"#,
        )?;
        let file = Rc::new(RefCell::new(TextFile::load(Some(path))?));
        let s = TextSession::new(file, &a.config, false);
        a.sessions.insert(
            id,
            TabEntry {
                owner: 1u64.into(),
                tree: None,
                content: TabContent::Text(s),
            },
        );
        a.open_picture_zoom(id, false);
        Ok(())
    }

    #[test]
    fn commands_and_settings_sync_all_tabs_and_new_files() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut a = AppState::new(true);
        add(&mut a, dir.path(), 1)?;
        add(&mut a, dir.path(), 2)?;
        for (cmd, mode) in [(Cmd::Fit(true), FitWidth), (Cmd::Zoom(1.), ActualSize)] {
            a.choose_zoom(1, cmd, None)?;
            assert_eq!(a.config.pictures.default_zoom_mode, mode);
            assert!(a.sessions.values().all(|e| e.picture_zoom_active(cmd)));
            a.open_picture_zoom(2, true);
            assert!(a.sessions[&2].picture_zoom_active(cmd));
        }
        add(&mut a, dir.path(), 3)?;
        assert!(a.sessions[&3].picture_zoom_active(Cmd::Zoom(1.)));
        let old = a.config.clone();
        a.config
            .set_leaf(None, "pictures.default_zoom_mode", FitWindow)?;
        a.sync_preferences(&old);
        assert!(
            a.sessions
                .values()
                .all(|e| e.picture_zoom_active(Cmd::Fit(false)))
        );
        assert!(a.config.picture_zoom_modes.is_empty());
        Ok(())
    }

    #[test]
    fn independent_images_keep_modes_across_scope_default_and_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut a = AppState::new(true);
        a.config.pictures.zoom_mode_scope = PictureZoomScope::PerImage;
        for id in 1..=3 {
            add(&mut a, dir.path(), id)?;
        }
        a.choose_zoom(1, Cmd::Zoom(1.), None)?;
        a.choose_zoom(2, Cmd::Fit(true), None)?;
        assert_eq!(a.config.pictures.default_zoom_mode, FitWindow);
        assert!(a.sessions[&3].picture_zoom_active(Cmd::Fit(false)));
        a.config
            .set_leaf(None, "pictures.default_zoom_mode", FitWidth)?;
        a.sync_picture_zoom();
        assert!(a.sessions[&3].picture_zoom_active(Cmd::Fit(true)));
        assert!(a.sessions[&1].picture_zoom_active(Cmd::Zoom(1.)));
        a.config.pictures.zoom_mode_scope = PictureZoomScope::Global;
        a.sync_picture_zoom();
        assert!(
            a.sessions
                .values()
                .all(|e| e.picture_zoom_active(Cmd::Fit(true)))
        );
        a.config.pictures.zoom_mode_scope = PictureZoomScope::PerImage;
        a.config.pictures.default_zoom_mode = FitWindow;
        a.sync_picture_zoom();
        let path = dir.path().join("settings.toml");
        a.config.save(&path)?;
        let mut restarted = AppState::new(true);
        restarted.config = AppConfig::load(&path)?;
        for (id, cmd) in [
            (2, Cmd::Fit(true)),
            (3, Cmd::Fit(false)),
            (1, Cmd::Zoom(1.)),
        ] {
            add(&mut restarted, dir.path(), id)?;
            assert!(restarted.sessions[&id].picture_zoom_active(cmd));
        }
        assert_eq!(restarted.config.picture_zoom_modes.len(), 2);
        Ok(())
    }

    #[test]
    fn actual_is_pixel_exact_and_only_free_zoom_can_cross_files() {
        let policy = Policy {
            scope: PictureZoomScope::PerImage,
            default: FitWindow,
            mode: ActualSize,
        };
        let width = Policy {
            mode: FitWidth,
            ..policy
        };
        let mut c = Camera::default();
        c.open_file(policy, false);
        for dpi in [1., 1.5, 2.] {
            c.arrange((800., 1200.), (500., 400.), dpi, false);
            assert_eq!(c.zoom, 1.);
            assert!((c.rect().w * dpi - 800.).abs() < 1e-9);
            assert!(c.active(Cmd::Zoom(1.)));
        }
        c.open_file(width, true);
        c.arrange((1000., 2000.), (500., 400.), 2., false);
        assert_eq!(c.zoom, 1.);
        assert!(!c.active(Cmd::Zoom(1.)) && c.active(Cmd::Fit(true)));
        c.step(2., true);
        c.open_file(policy, true);
        assert_eq!((c.mode, c.zoom), (Fit::Free, 2.));
        c.open_file(policy, false);
        assert_eq!((c.mode, c.zoom), (Fit::Actual, 1.));
    }
}
