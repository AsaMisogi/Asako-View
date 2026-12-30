//! 文档缩放的唯一写入口。旧 pictures.* 和路径表是持久化协议，不是视图能力门。
//! 模式跨窗口共享，视口、字号、像素倍率和手势属于各自的显示目标。
use super::*;
use PictureZoomMode::*;
use PictureZoomScope::*;
use config::{PicturePrefs, PictureZoomMode, PictureZoomScope, ZoomSlot};
type XY = (f64, f64);
#[derive(Clone, Copy)]
pub(crate) struct Policy {
    pub scope: PictureZoomScope,
    pub default: PictureZoomMode,
    pub mode: PictureZoomMode,
    pub remember: bool,
}

impl Policy {
    pub(crate) fn resolve(config: &AppConfig, prefs: &PicturePrefs, key: Option<&Path>) -> Self {
        let default = prefs.default_zoom_mode;
        let scope = prefs.zoom_mode_scope;
        let mode = match scope {
            PictureZoomScope::Global => default,
            PictureZoomScope::PerImage => {
                key.and_then(|k| config.picture_zoom(k)).unwrap_or(default)
            }
        };
        Self {
            remember: prefs.remember_file_zoom,
            scope,
            default,
            mode,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Picture,
    Page,
    Source,
    Reading,
    Svg,
    Web,
    Plugin,
}
#[derive(Default)]
pub(crate) struct State {
    policy: Option<Policy>,
    target: Option<Target>,
    /// 自由倍率与适配模式分开；纸面保留目标值，不能用动画中间帧恢复。
    pub manual: bool,
    pub factor: Option<f64>,
}
impl State {
    pub fn mode(&self) -> PictureZoomMode {
        self.policy.map_or(FitWindow, |p| p.mode)
    }
}
fn mode(cmd: Cmd) -> Option<PictureZoomMode> {
    match cmd {
        Cmd::Fit(true) => Some(FitWidth),
        Cmd::Fit(false) => Some(FitWindow),
        Cmd::Zoom(1.) => Some(ActualSize),
        _ => None,
    }
}
impl TabEntry {
    pub(crate) fn file_plugin(&self) -> bool {
        matches!(&self.content,TabContent::Extension(p) if p.path.is_some())
    }
    fn zoom_target(&self) -> Option<Target> {
        Some(match &self.content {
            TabContent::Picture(_) if self.has_picture_camera() => Target::Picture,
            TabContent::Pdf(s) => {
                if s.source.active {
                    Target::Source
                } else {
                    Target::Page
                }
            }
            TabContent::Text(s) => {
                let rich = s.file.borrow().rich;
                if s.mode == ViewMode::Source {
                    Target::Source
                } else if rich == RichViewKind::Svg {
                    Target::Svg
                } else if s.page.enabled(rich) {
                    Target::Web
                } else {
                    Target::Reading
                }
            }
            TabContent::Extension(_) if self.file_plugin() => Target::Plugin,
            _ => return None,
        })
    }
    fn zoom_slot(&self) -> Option<ZoomSlot> {
        Some(match self.zoom_target()? {
            Target::Picture | Target::Svg => ZoomSlot::Picture,
            Target::Page => ZoomSlot::Page,
            Target::Source => ZoomSlot::Source,
            Target::Reading | Target::Web => ZoomSlot::Reading,
            Target::Plugin => return None,
        })
    }
    fn binding(&self) -> Option<&State> {
        match &self.content {
            TabContent::Text(s) => Some(&s.zoom_state),
            TabContent::Pdf(s) => Some(&s.zoom_state),
            TabContent::Extension(s) => Some(&s.zoom_state),
            _ => None,
        }
    }
    fn current_policy(&self) -> Option<Policy> {
        if self.picture().is_some() && self.has_picture_camera() {
            self.camera_policy()
        } else {
            self.binding()?.policy
        }
    }
    fn zoom_key(&self, scope: PictureZoomScope) -> Option<PathBuf> {
        // 不使用 session_path，文件夹主页和在线图集没有稳定文件键。试读也不读写原文件的记录。
        if scope != PerImage {
            return None;
        }
        if let Some(s) = self.text() {
            let file = s.file.borrow();
            return (file.path.is_some() && file.rich != RichViewKind::Trial)
                .then(|| file.key.clone());
        }
        self.path().map(|p| file_key(&p))
    }
    pub(crate) fn zoom_active(&self, cmd: Cmd) -> bool {
        let Some(mode) = mode(cmd) else { return false };
        match self.zoom_target() {
            Some(Target::Picture | Target::Svg) => self.picture_zoom_active(cmd),
            Some(Target::Page) => self.pdf().is_some_and(|s| s.page_mode() == Some(mode)),
            Some(Target::Web | Target::Plugin) => self
                .binding()
                .is_some_and(|b| !b.manual && b.mode() == mode),
            Some(_) => self.flow().is_some_and(|f| f.zoom_mode == Some(mode)),
            None => false,
        }
    }
    pub(crate) fn zoom_factor(&self) -> f64 {
        match self.zoom_target() {
            Some(Target::Picture | Target::Svg) => self.camera_factor(),
            Some(Target::Page) => self.pdf().unwrap().view.zoom(),
            Some(Target::Web) => self.text().unwrap().page.zoom(),
            Some(Target::Plugin) => self.binding().unwrap().factor.unwrap_or(1.),
            _ => self.flow().map_or(1., |f| f.zoom),
        }
    }
    fn project(
        &mut self,
        config: &AppConfig,
        policy: Policy,
        force: bool,
        open: Option<bool>,
        anchor: Option<XY>,
    ) {
        let Some(target) = self.zoom_target() else {
            return;
        };
        let reroute = self.binding().is_some_and(|b| b.target != Some(target));
        let changed = self.current_policy().is_none_or(|p| {
            p.scope != policy.scope || p.mode != policy.mode || p.remember != policy.remember
        });
        let apply = force || changed || reroute || open.is_some();
        // 仅打开、切换视图或策略投影时读表。手动记录优先于两种作用域的适配模式。
        let factor = if apply && policy.remember {
            self.zoom_slot()
                .and_then(|slot| config.file_zoom(&self.zoom_key(PerImage)?, slot))
        } else {
            None
        };
        if matches!(target, Target::Picture | Target::Svg) {
            // SVG 往返源码不会销毁相机。仅路由返回、且相机仍绑定同一策略时，
            // 不强行重做适窗；显式选择、重新打开及策略变化仍走原投影。
            let resume = target == Target::Svg
                && !force
                && open.is_none()
                && self
                    .binding()
                    .is_some_and(|b| b.target == Some(Target::Source))
                && self.camera_policy().is_some_and(|p| {
                    p.scope == policy.scope
                        && p.default == policy.default
                        && p.mode == policy.mode
                        && p.remember == policy.remember
                });
            self.project_camera(
                policy,
                apply && (!resume || factor.is_some()),
                open,
                anchor,
                factor,
            );
            if target == Target::Picture {
                return;
            }
        }
        let state = match &mut self.content {
            TabContent::Text(s) => &mut s.zoom_state,
            TabContent::Pdf(s) => &mut s.zoom_state,
            TabContent::Extension(s) => &mut s.zoom_state,
            _ => return,
        };
        state.policy = Some(policy);
        state.target = Some(target);
        if !apply {
            return;
        }
        state.manual = factor.is_some();
        state.factor = factor;
        match target {
            Target::Page => {
                let s = self.pdf_mut().unwrap();
                if s.dimensions.0 > 48. && s.dimensions.1 > 48. && s.pending_open.is_none() {
                    if let Some(z) = factor {
                        s.freeze();
                        s.zoom(z);
                        s.advance();
                    } else {
                        s.project_page(policy.mode);
                    }
                } else if s.pending_open.is_none() && s.dimensions.2 > 0. {
                    // 已布局过的分屏可能暂时只有几像素。保留真实页内位置，等下个有效尺寸再算。
                    s.pending_open = Some(Some(Bookmark::capture(
                        &s.meta.path,
                        s.current(),
                        &s.layout,
                        &s.view,
                    )));
                }
            }
            Target::Web => {
                let s = self.text_mut().unwrap();
                s.page.zoom = factor.unwrap_or(1.);
                s.flow.zoom_mode = Some(policy.mode);
                s.flow.zoom = 1.;
            }
            Target::Reading | Target::Source => {
                let f = self.flow_mut().unwrap();
                f.zoom_mode = factor.is_none().then_some(policy.mode);
                f.zoom = factor.unwrap_or(1.);
                f.bare_zoom = None;
                f.display_size = None;
                // 初次投影优先于段内书签校正，不能把等待首帧排版的正文位置刹掉。
                let seek = f.book_seek;
                f.brake();
                f.book_seek = seek;
            }
            _ => {}
        }
    }
}
impl AppState {
    fn record_manual_zoom(&mut self, id: TabId) -> bool {
        let Some(e) = self.sessions.get(&id) else {
            return false;
        };
        if !self
            .config
            .prefs(self.routing.scope(e.owner))
            .pictures
            .remember_file_zoom
            || e.picture().is_some_and(|p| p.editor.active())
        {
            return false;
        }
        let Some((key, slot)) = e.zoom_key(PerImage).zip(e.zoom_slot()) else {
            return false;
        };
        let z = if slot == ZoomSlot::Picture {
            e.camera_target()
        } else {
            e.zoom_factor()
        };
        self.config.set_file_zoom(key, slot, Some(z));
        self.save();
        true
    }
    pub(crate) fn clear_picture_zoom(&mut self, id: TabId) -> bool {
        let e = &self.sessions[&id];
        if e.zoom_slot() != Some(ZoomSlot::Picture)
            || e.picture().is_some_and(|p| p.editor.active())
        {
            return false;
        }
        let Some(key) = e.zoom_key(PerImage) else {
            return false;
        };
        if self.config.file_zoom(&key, ZoomSlot::Picture).is_none() {
            return false;
        }
        self.config.set_file_zoom(key, ZoomSlot::Picture, None);
        self.save();
        true
    }
    /// ensure_zoom 不在每帧查倍率表。只重投同文件的其他相机，保留发起端的锚点和返回点。
    pub(crate) fn sync_picture_zoom_peers(&mut self, id: TabId) -> bool {
        if self.sessions.len() < 2 {
            return false;
        }
        let Some(key) = self.sessions[&id].zoom_key(PerImage) else {
            return false;
        };
        let factor = self.config.file_zoom(&key, ZoomSlot::Picture);
        let mut updated = false;
        for (&other, e) in &mut self.sessions {
            if other == id
                || !e.has_picture_camera()
                || e.picture().is_some_and(|p| p.editor.active())
                || e.zoom_key(PerImage).as_ref() != Some(&key)
            {
                continue;
            }
            let prefs = &self.config.prefs(self.routing.scope(e.owner)).pictures;
            if prefs.remember_file_zoom {
                // SVG 可能正在看源码；只更新它保留的预览相机，不能改动源码字号。
                let policy = Policy::resolve(&self.config, prefs, Some(&key));
                e.project_camera(policy, true, None, None, factor);
                updated = true;
            }
        }
        updated
    }
    pub(crate) fn open_document_zoom(&mut self, id: TabId, switching: bool) {
        let e = self.sessions.get_mut(&id).unwrap();
        if e.zoom_target().is_none() {
            return;
        }
        let prefs = &self.config.prefs(self.routing.scope(e.owner)).pictures;
        let key = e.zoom_key(if prefs.remember_file_zoom {
            PerImage
        } else {
            prefs.zoom_mode_scope
        });
        let policy = Policy::resolve(&self.config, prefs, key.as_deref());
        e.project(
            &self.config,
            policy,
            true,
            Some(switching && prefs.keep_file_zoom),
            None,
        );
        if key.is_some_and(|k| self.config.touch_picture_zoom(&k)) {
            self.save();
        }
    }
    /// 路由和工作区切换只比较枚举，普通重画不做路径规范化、查表、touch 或写盘。
    pub(crate) fn ensure_zoom(&mut self, id: TabId) {
        let Some(e) = self.sessions.get_mut(&id) else {
            return;
        };
        let Some(target) = e.zoom_target() else {
            return;
        };
        let prefs = &self.config.prefs(self.routing.scope(e.owner)).pictures;
        if let Some(p) = e.current_policy()
            && p.scope == prefs.zoom_mode_scope
            && p.default == prefs.default_zoom_mode
            && p.remember == prefs.remember_file_zoom
        {
            if e.binding().is_some_and(|b| b.target != Some(target)) {
                e.project(&self.config, p, target != Target::Svg, None, None);
            }
            return;
        }
        let key = e.zoom_key(prefs.zoom_mode_scope);
        let p = Policy::resolve(&self.config, prefs, key.as_deref());
        let initial = e.current_policy().is_none();
        e.project(&self.config, p, false, None, None);
        if initial
            && prefs.remember_file_zoom
            && let Some(k) = e.zoom_key(PerImage)
            && self.config.touch_picture_zoom(&k)
        {
            self.save();
        }
    }
    pub(crate) fn sync_document_zoom(&mut self) {
        self.propagate_zoom(None, None);
    }
    fn propagate_zoom(&mut self, source: Option<TabId>, anchor: Option<XY>) {
        let origin = source.map(|id| self.routing.scope(self.sessions[&id].owner));
        let source_key = source.and_then(|id| {
            self.sessions[&id]
                .zoom_key(self.config.prefs(origin.flatten()).pictures.zoom_mode_scope)
        });
        for (&id, e) in &mut self.sessions {
            if e.zoom_target().is_none() {
                continue;
            }
            let name = self.routing.scope(e.owner);
            let prefs = &self.config.prefs(name).pictures;
            let key = e.zoom_key(prefs.zoom_mode_scope);
            let mut p = Policy::resolve(&self.config, prefs, key.as_deref());
            if p.scope == PerImage
                && key.is_none()
                && let Some(old) = e.current_policy()
                && old.scope == p.scope
                && old.default == p.default
            {
                p.mode = old.mode;
            }
            let direct = source == Some(id);
            let force = direct
                || (p.scope == Global && origin == Some(name))
                || (source_key.is_some() && source_key == key);
            e.project(
                &self.config,
                p,
                force,
                None,
                if direct { anchor } else { None },
            );
        }
    }
    pub(crate) fn choose_zoom(
        &mut self,
        id: TabId,
        cmd: Cmd,
        anchor: Option<XY>,
    ) -> anyhow::Result<()> {
        let Some(mode) = mode(cmd) else { return Ok(()) };
        let e = &self.sessions[&id];
        if e.zoom_target().is_none() || e.picture().is_some_and(|p| p.editor.active()) {
            return Ok(());
        }
        let name = self.routing.scope(e.owner);
        let prefs = &self.config.prefs(name).pictures;
        let clear = e.zoom_key(PerImage).zip(e.zoom_slot());
        match prefs.zoom_mode_scope {
            Global => self
                .config
                .set_leaf(name, "pictures.default_zoom_mode", mode)?,
            PerImage => {
                if let Some(key) = e.zoom_key(PerImage) {
                    self.config.remember_picture_zoom(key, mode);
                } else {
                    let p = Policy {
                        mode,
                        ..Policy::resolve(&self.config, prefs, None)
                    };
                    self.sessions.get_mut(&id).unwrap().project(
                        &self.config,
                        p,
                        true,
                        None,
                        anchor,
                    );
                    return Ok(());
                }
            }
        }
        // 主动选择才清当前槽；全局联动不能抹掉别的文件或同一本书另一引擎的倍率。
        if let Some((path, slot)) = clear {
            self.config.set_file_zoom(path, slot, None);
        }
        self.propagate_zoom(Some(id), anchor);
        self.save();
        Ok(())
    }
}
impl WorkspaceWindow {
    // 只接明确的手动缩放（含双击返回自由倍率），不从重排、联动或历史回放反推手动值。
    pub(crate) fn manual_zoom(&self, id: TabId, cx: &mut App) -> bool {
        !self.frame.bare && !self.opening.visible() && state(cx).record_manual_zoom(id)
    }
    pub(crate) fn choose_document_zoom(
        &mut self,
        id: TabId,
        cmd: Cmd,
        anchor: Option<XY>,
        cx: &mut Context<Self>,
    ) {
        if self.frame.bare || self.opening.visible() {
            return;
        }
        if let Err(e) = state(cx).choose_zoom(id, cmd, anchor) {
            return self.notify(e.to_string(), cx);
        }
        if let Some(split) = &mut self.split {
            split.reset_sync();
        }
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    const MODES: [(Cmd, PictureZoomMode); 3] = [
        (Cmd::Fit(true), FitWidth),
        (Cmd::Zoom(1.), ActualSize),
        (Cmd::Fit(false), FitWindow),
    ];
    fn entry(content: TabContent) -> TabEntry {
        TabEntry {
            owner: 1u64.into(),
            tree: None,
            content,
        }
    }
    fn document(name: &str, path: &Path, a: &AppState) -> anyhow::Result<TabContent> {
        use DocumentKind::*;
        Ok(match name {
            "pdf" | "comic" | "ppt" | "paged" | "extract" => {
                let mut s = test_session();
                let meta = Arc::get_mut(&mut s.meta).unwrap();
                meta.path = path.to_owned();
                meta.kind = match name {
                    "comic" => Comic,
                    "ppt" => Presentation,
                    "paged" => Epub,
                    _ => Pdf,
                };
                s.source.active = name == "extract";
                TabContent::Pdf(s)
            }
            "plugin" => TabContent::Extension(extensions::Page {
                zoom_state: Default::default(),
                key: "test".into(),
                title: name.into(),
                path: Some(path.into()),
                launch: None,
            }),
            _ => {
                let mut f = TextFile::draft(format!("A.{name}"))?;
                f.path = Some(path.into());
                f.key = file_key(path);
                f.kind = match name {
                    "docx" => Word,
                    "xlsx" => Workbook,
                    "md" => Markdown,
                    "epub" => {
                        f.book_media = Some(path.into());
                        Epub
                    }
                    "rs" => Code,
                    _ => PlainText,
                };
                f.rich = RichViewKind::classify(path, f.kind, false);
                let mut s = TextSession::new(Rc::new(RefCell::new(f)), &a.config, false);
                s.mode = if name == "rs" {
                    ViewMode::Source
                } else {
                    ViewMode::Reading
                };
                TabContent::Text(s)
            }
        })
    }
    #[test]
    fn manual_zoom_precedes_fit_and_is_scoped_by_view() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("book.epub");
        let key = file_key(&path);
        for scope in [Global, PerImage] {
            let mut a = AppState::new(true);
            a.config.pictures.zoom_mode_scope = scope;
            a.config.restore_reading_position = false;
            a.sessions.insert(1, entry(document("paged", &path, &a)?));
            a.open_document_zoom(1, false);
            a.sessions
                .get_mut(&1)
                .unwrap()
                .pdf_mut()
                .unwrap()
                .zoom(1.25);
            a.record_manual_zoom(1);
            a.sessions.insert(2, entry(document("epub", &path, &a)?));
            a.open_document_zoom(2, false);
            a.sessions.get_mut(&2).unwrap().flow_mut().unwrap().zoom = 1.75;
            a.record_manual_zoom(2);
            a.sessions
                .get_mut(&1)
                .unwrap()
                .pdf_mut()
                .unwrap()
                .source
                .active = true;
            a.ensure_zoom(1);
            assert_eq!(a.sessions[&1].zoom_factor(), 1.);
            a.sessions.get_mut(&1).unwrap().flow_mut().unwrap().zoom = 0.85;
            a.record_manual_zoom(1);
            a.sessions
                .get_mut(&1)
                .unwrap()
                .pdf_mut()
                .unwrap()
                .source
                .active = false;
            a.ensure_zoom(1);
            assert_eq!(a.sessions[&1].zoom_factor(), 1.25);
            let mut slide = test_session();
            let zoom = std::mem::take(
                &mut a
                    .sessions
                    .get_mut(&1)
                    .unwrap()
                    .pdf_mut()
                    .unwrap()
                    .zoom_state,
            );
            presentation::restore_slide(&mut slide, 8, zoom);
            assert_eq!(slide.view.zoom(), 1.25);
            a.sessions.insert(1, entry(document("paged", &path, &a)?));
            a.open_document_zoom(1, false);
            assert_eq!(a.sessions[&1].zoom_factor(), 1.25);
            a.choose_zoom(1, Cmd::Fit(false), None)?;
            assert!(a.sessions[&1].zoom_active(Cmd::Fit(false)));
            assert_eq!(a.config.file_zoom(&key, ZoomSlot::Page), None);
            assert_eq!(a.config.file_zoom(&key, ZoomSlot::Reading), Some(1.75));
            assert_eq!(a.config.file_zoom(&key, ZoomSlot::Source), Some(0.85));
            a.config.pictures.remember_file_zoom = false;
            a.open_document_zoom(2, false);
            assert_eq!(a.sessions[&2].zoom_factor(), 1.);
            a.record_manual_zoom(2);
            assert_eq!(a.config.file_zoom(&key, ZoomSlot::Reading), Some(1.75));
        }
        Ok(())
    }

    #[test]
    fn inspection_only_updates_the_same_files_preview() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("same.svg");
        let other = dir.path().join("other.svg");
        let key = file_key(&path);
        let mut a = AppState::new(true);
        a.config.pictures.zoom_mode_scope = PerImage;
        a.config.remember_picture_zoom(key.clone(), FitWidth);
        for (path, slot, z) in [
            (&path, ZoomSlot::Picture, 1.75),
            (&path, ZoomSlot::Source, 0.85),
            (&other, ZoomSlot::Picture, 1.8),
        ] {
            a.config.set_file_zoom(file_key(path), slot, Some(z));
        }
        for (id, file) in [(1, &path), (2, &path), (3, &other)] {
            a.sessions.insert(id, entry(document("svg", file, &a)?));
            a.open_document_zoom(id, false);
        }
        let switch = |a: &mut AppState, mode| {
            a.sessions.get_mut(&2).unwrap().text_mut().unwrap().mode = mode;
            a.ensure_zoom(2);
        };
        switch(&mut a, ViewMode::Source);
        assert_eq!(a.sessions[&2].zoom_factor(), 0.85);
        assert!(a.clear_picture_zoom(1));
        assert!(!a.clear_picture_zoom(1)); // 第二次双击回适配时不再触发保存。
        assert!(a.sync_picture_zoom_peers(1));
        assert_eq!(a.config.file_zoom(&key, ZoomSlot::Picture), None);
        assert_eq!(a.config.file_zoom(&key, ZoomSlot::Source), Some(0.85));
        assert_eq!(a.sessions[&2].zoom_factor(), 0.85);
        switch(&mut a, ViewMode::Reading);
        assert!(a.sessions[&2].picture_zoom_active(Cmd::Fit(true)));
        assert_eq!(a.config.picture_zoom(&key), Some(FitWidth));
        assert_eq!(a.config.pictures.default_zoom_mode, FitWindow);

        // 同步不能覆盖发起端；它返回自由倍率时，另一标签和新打开的相机都读回该值。
        assert_eq!(a.sessions[&1].camera_target(), 1.75);
        assert!(a.record_manual_zoom(1));
        assert!(a.sync_picture_zoom_peers(1));
        a.ensure_zoom(2);
        assert_eq!(a.sessions[&2].camera_target(), 1.75);
        a.open_document_zoom(2, false);
        assert_eq!(a.sessions[&2].camera_target(), 1.75);
        assert_eq!(
            a.config.file_zoom(&file_key(&other), ZoomSlot::Picture),
            Some(1.8)
        );
        assert_eq!(a.sessions[&3].camera_target(), 1.8);

        a.config.pictures.remember_file_zoom = false;
        assert!(a.clear_picture_zoom(1));
        assert!(!a.record_manual_zoom(1));
        assert_eq!(a.config.file_zoom(&key, ZoomSlot::Picture), None);
        Ok(())
    }

    #[test]
    fn trial_cannot_claim_the_original_files_zoom() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("trial.txt");
        let key = file_key(&path);
        let mut a = AppState::new(true);
        a.config.pictures.zoom_mode_scope = PerImage;
        a.config
            .set_file_zoom(key.clone(), ZoomSlot::Reading, Some(1.75));
        let file = entry(document("txt", &path, &a)?);
        file.text().unwrap().file.borrow_mut().rich = RichViewKind::Trial;
        a.sessions.insert(1, file);
        a.open_document_zoom(1, false);
        assert_eq!(a.sessions[&1].zoom_factor(), 1.);
        a.sessions.get_mut(&1).unwrap().flow_mut().unwrap().zoom = 1.25;
        a.record_manual_zoom(1);
        a.choose_zoom(1, Cmd::Fit(true), None)?;
        assert_eq!(a.config.picture_zoom(&key), None);
        assert_eq!(a.config.file_zoom(&key, ZoomSlot::Reading), Some(1.75));
        Ok(())
    }

    #[test]
    fn document_zoom_matrix() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for scope in [Global, PerImage] {
            let mut a = AppState::new(true);
            a.config.pictures.zoom_mode_scope = scope;
            let other = dir.path().join("另一个.txt");
            a.sessions.insert(3, entry(document("txt", &other, &a)?));
            a.open_document_zoom(3, false);
            for ext in [
                "txt", "md", "docx", "epub", "rs", "csv", "xlsx", "json", "xml", "css", "html",
                "svg", "pdf", "comic", "ppt", "paged", "extract", "plugin",
            ] {
                let path = dir.path().join(format!("A.{ext}"));
                for id in [1, 2] {
                    a.sessions.insert(id, entry(document(ext, &path, &a)?));
                    a.open_document_zoom(id, false);
                }
                for (cmd, mode) in MODES {
                    a.choose_zoom(1, cmd, None)?;
                    for id in [1, 2] {
                        assert!(
                            a.sessions[&id].zoom_active(cmd),
                            "{ext} {scope:?} {mode:?} id={id}"
                        );
                    }
                    if scope == PerImage {
                        assert_eq!(a.config.picture_zoom(&file_key(&path)), Some(mode));
                        assert!(a.sessions[&3].zoom_active(Cmd::Fit(false)));
                    } else {
                        assert!(a.config.picture_zoom_modes.is_empty());
                        assert!(a.sessions[&3].zoom_active(cmd));
                    }
                    if let Some(s) = a.sessions.get_mut(&1).unwrap().text_mut() {
                        let old = s.mode;
                        s.mode = ViewMode::Source;
                        a.ensure_zoom(1);
                        assert!(a.sessions[&1].zoom_active(cmd));
                        a.sessions.get_mut(&1).unwrap().text_mut().unwrap().mode = old;
                        a.ensure_zoom(1);
                    }
                    a.open_document_zoom(2, false);
                    assert!(a.sessions[&2].zoom_active(cmd));
                }
            }
        }
        Ok(())
    }
    #[test]
    fn zoom_bookmark_reading_line_and_slide_replacement() {
        for (_, mode) in MODES {
            let mut s = test_session();
            s.zoom_state.policy = Some(Policy {
                mode,
                remember: true,
                scope: Global,
                default: mode,
            });
            let mut mark = Bookmark::capture(&s.meta.path, 40, &s.layout, &s.view);
            mark.zoom = 2.5;
            mark.page_offset_x = Some(100.);
            mark.page_offset_y = Some(550.);
            s.pending_open = Some(Some(mark));
            s.resize_view((0., 0., 1.));
            assert!(s.pending_open.is_some());
            s.resize_view((900., 720., 1.));
            assert_eq!(s.current(), 40);
            assert_eq!(s.page_mode(), Some(mode));
            if mode == ActualSize {
                let rect = s.layout.page_rect(40, 1.);
                assert!((s.view.scroll_y - rect.y - 68.8).abs() < 0.1);
            }
            let mut new = test_session();
            new.dimensions = (1100., 600., 1.5);
            presentation::restore_slide(&mut new, s.current(), s.zoom_state);
            assert_eq!(new.current(), 40);
            assert_eq!(new.page_mode(), Some(mode));
            let z = if mode == ActualSize {
                1.
            } else {
                new.layout.fit_zoom(40, 1068., 576., mode == FitWidth)
            };
            assert!((new.view.zoom() - z).abs() < 0.001);
        }
    }
}
