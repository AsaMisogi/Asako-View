//! 图片与 SVG 的投影适配器；双击和滚轮同步手动倍率，不回写用户选择的适配模式。
use super::*;
pub(super) use crate::zoom_policy::Policy;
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
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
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
    pub(crate) fn has_picture_camera(&self) -> bool {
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

    pub(crate) fn camera_policy(&self) -> Option<Policy> {
        camera(self).policy
    }
    pub(crate) fn camera_factor(&self) -> f64 {
        camera(self).zoom
    }
    pub(crate) fn camera_target(&self) -> f64 {
        let c = camera(self);
        c.chase.as_ref().map_or(c.zoom, |m| m.target)
    }
    pub(crate) fn project_camera(
        &mut self,
        policy: Policy,
        force: bool,
        open: Option<bool>,
        anchor: Option<XY>,
        factor: Option<f64>,
    ) {
        let c = camera_mut(self);
        if let Some(keep) = open {
            c.open_file(policy, keep)
        } else {
            c.apply_policy(policy, force, anchor)
        }
        if let Some(z) = factor {
            c.absolute(z);
        }
    }
}
pub(super) fn ensure_policy(id: TabId, cx: &mut App) {
    state(cx).ensure_zoom(id);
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
        a.open_document_zoom(id, false);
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
            a.open_document_zoom(2, true);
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
        a.sync_document_zoom();
        assert!(a.sessions[&3].picture_zoom_active(Cmd::Fit(true)));
        assert!(a.sessions[&1].picture_zoom_active(Cmd::Zoom(1.)));
        a.config.pictures.zoom_mode_scope = PictureZoomScope::Global;
        a.sync_document_zoom();
        assert!(
            a.sessions
                .values()
                .all(|e| e.picture_zoom_active(Cmd::Fit(true)))
        );
        a.config.pictures.zoom_mode_scope = PictureZoomScope::PerImage;
        a.config.pictures.default_zoom_mode = FitWindow;
        a.sync_document_zoom();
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
    fn svg_manual_zoom_survives_reopen_but_not_actual_size() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut a = AppState::new(true);
        add(&mut a, dir.path(), 1)?;
        let key = file_key(&a.sessions[&1].path().unwrap());
        let slot = config::ZoomSlot::Picture;
        a.config.set_file_zoom(key.clone(), slot, Some(1.75));
        add(&mut a, dir.path(), 1)?;
        assert_eq!(a.sessions[&1].camera_target(), 1.75);
        a.choose_zoom(1, Cmd::Zoom(1.), None)?;
        assert_eq!(a.config.file_zoom(&key, slot), None);
        add(&mut a, dir.path(), 1)?;
        assert!(a.sessions[&1].picture_zoom_active(Cmd::Zoom(1.)));
        Ok(())
    }

    #[test]
    fn svg_inspection_does_not_write_zoom_policy() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut a = AppState::new(true);
        a.config.pictures.zoom_mode_scope = PictureZoomScope::PerImage;
        add(&mut a, dir.path(), 1)?;
        a.choose_zoom(1, Cmd::Zoom(1.), None)?;
        let saved = a.config.picture_zoom_modes.clone();
        let camera = camera_mut(a.sessions.get_mut(&1).unwrap());
        camera.arrange((800., 1200.), (500., 400.), 1.5, false);
        camera.inspect((50., 60.), DoubleClickReturn::FitWidth);
        assert_eq!(camera.mode, Fit::Width);
        camera.inspect((50., 60.), DoubleClickReturn::Previous);
        assert_eq!(camera.mode, Fit::Actual);
        camera.inspect((50., 60.), DoubleClickReturn::FitWindow);
        assert_eq!(camera.mode, Fit::Page);
        assert_eq!(a.config.pictures.default_zoom_mode, FitWindow);
        assert_eq!(a.config.picture_zoom_modes, saved);
        Ok(())
    }

    #[test]
    fn actual_is_pixel_exact_and_only_free_zoom_can_cross_files() {
        let policy = Policy {
            remember: true,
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
