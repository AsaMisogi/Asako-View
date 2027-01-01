//! 窗口微动效。这里没有“每 16ms 唤醒”的时钟：事件产生第一帧，未结束的
//! 插值才向合成器借下一帧。窗口被遮挡、掉帧后按真实时间追上，不补画历史帧。
//! 正文惯性仍由 motion 处理；界面和纸面共享同一个 Instant，命中区也用本帧尺寸。
use super::*;

pub fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}
pub fn ease_out_back(t: f32) -> f32 {
    // 仅给图标的变换使用；不让回弹越出布局边界或透明度区间。
    let x = t - 1.;
    1. + x * x * (2.70158 * x + 1.70158)
}

/// 合并同一窗口内的请求。即便抽屉、开关与弹窗同时运动，也只注册一次回调。
pub struct Frame {
    pub now: Instant,
    pub reduced: bool,
    pending: bool,
}
impl Frame {
    pub fn new(now: Instant, reduced: bool) -> Self {
        Self {
            now,
            reduced,
            pending: false,
        }
    }
    pub fn finish(self, w: &Window) {
        if self.pending {
            w.request_animation_frame();
        }
    }
    /// 仅用于无法预估总量的在途操作。一个来回为一个周期，减弱动效时保留静态标记。
    pub fn sweep(&mut self, start: Instant) -> f32 {
        if self.reduced {
            return 0.5;
        }
        self.pending = true;
        let elapsed = self.now.saturating_duration_since(start).as_secs_f32();
        0.5 - 0.5 * (std::f32::consts::TAU * elapsed / 1.5).cos()
    }
}

/// 一个槽只驱动一个连续属性（或共享进度的一组属性）。from/target 是逻辑值，
/// 不必限于 0..1，例如分段控件可直接用 0、1、2 三个位置。
pub struct Tween {
    from: f32,
    target: f32,
    value: f32,
    start: Option<Instant>,
    duration_ms: u64,
    curve: fn(f32) -> f32,
}
impl Default for Tween {
    fn default() -> Self {
        Self::at(0.)
    }
}
impl Tween {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            value,
            start: None,
            duration_ms: 0,
            curve: ease_out_cubic,
        }
    }
    pub fn running(&self) -> bool {
        self.start.is_some()
    }
    pub fn value(&self) -> f32 {
        self.value
    }
    pub fn to(&mut self, target: f32, ms: u64, frame: &mut Frame) -> f32 {
        self.sample(target, ms, frame, ease_out_cubic)
    }
    fn sample(&mut self, target: f32, ms: u64, frame: &mut Frame, curve: fn(f32) -> f32) -> f32 {
        if frame.reduced || ms == 0 {
            *self = Self::at(target);
            return target;
        }
        // 先采样旧轨迹，再从该点掉头。连点不会跳回 0/1，也不会延长同向动画。
        if let Some(start) = self.start {
            let elapsed = frame.now.saturating_duration_since(start);
            if elapsed >= Duration::from_millis(self.duration_ms) {
                *self = Self::at(self.target);
            } else {
                let t = elapsed.as_secs_f32() * 1000. / self.duration_ms as f32;
                self.value = self.from + (self.target - self.from) * (self.curve)(t);
            }
        }
        if target != self.target {
            self.duration_ms = ms;
            self.curve = curve;
            self.from = self.value;
            self.target = target;
            self.start = (self.from != target).then_some(frame.now);
        }
        frame.pending |= self.start.is_some();
        self.value
    }
    /// 入场结束后保持静止，离场立即撤销命中区。再次打开从零开始。
    pub fn enter(&mut self, visible: bool, ms: u64, frame: &mut Frame) -> f32 {
        if !visible {
            *self = Self::default();
            return 0.;
        }
        self.to(1., ms, frame)
    }
}

/// 每个面板保留自己的透明度和位移。开合距离不同，不能把位移写成
/// (1-alpha)*距离，否则中断的一帧会从 10px 的轨道跳到 8px。
#[derive(Default)]
pub struct Sheet {
    pub alpha: Tween,
    pub y: Tween,
}
impl Sheet {
    fn update(&mut self, open: bool, frame: &mut Frame) {
        if !self.alpha.running() && self.alpha.value() == 0. {
            if !open {
                return;
            }
            self.y = Tween::at(10.);
        }
        let ms = if open { 200 } else { 150 };
        self.alpha.to(f32::from(open), ms, frame);
        self.y.to(if open { 0. } else { 8. }, ms, frame);
    }
}
#[derive(Default)]
pub struct Sheets {
    pub shade: Tween,
    pub settings: Sheet,
    pub palette: Sheet,
    pub tab: Tween,
    pub content: Tween,
    page: Option<SettingsPage>,
}
impl Sheets {
    fn update(&mut self, modal: Modal, page: SettingsPage, f: &mut Frame) {
        let settings = modal == Modal::Settings;
        let palette = modal == Modal::Palette;
        let dark = settings
            || palette
            || matches!(modal, Modal::Favorites | Modal::Workspaces | Modal::Export);
        self.shade
            .to(f32::from(dark), if dark { 160 } else { 140 }, f);
        self.settings.update(settings, f);
        self.palette.update(palette, f);
        if settings {
            let target = page as usize as f32;
            if self.page.is_none() {
                self.tab = Tween::at(target);
                self.content = Tween::at(1.);
            } else if self.page != Some(page) {
                self.content = Tween::default();
            }
            self.tab.to(target, 150, f);
            self.content.to(1., 110, f);
            self.page = Some(page);
        } else if !self.settings.alpha.running() {
            self.page = None;
        }
    }
}

/// 按界面、图形、业务实例区分，不能拿命令当键：同一命令可能同时出现在三处。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct IconId(pub &'static str, pub &'static str, pub usize);
#[derive(Clone, Copy, Default)]
pub struct Pose {
    pub hover: f32,
    pub press: f32,
    pub active: f32,
    pub kick: f32,
}
#[derive(Default)]
struct Slot {
    inside: bool,
    down: bool,
    hover: Tween,
    press: Tween,
    active: Tween,
    kick: Tween,
}
/// mounted 只存本帧的业务位，供下帧区分“初次显示”和“用户切换”。
/// 大对象只分配给有交互的图标；卸载时即便鼠标没离开也能收回。
#[derive(Default)]
pub struct Icons {
    mounted: HashMap<IconId, bool>,
    previous: HashMap<IconId, bool>,
    slots: HashMap<IconId, Slot>,
    frame: Option<Frame>,
}
impl Icons {
    pub fn begin(&mut self, f: &Frame) {
        std::mem::swap(&mut self.previous, &mut self.mounted);
        self.mounted.clear();
        self.frame = Some(Frame::new(f.now, f.reduced));
    }
    pub fn end(&mut self, f: &mut Frame) {
        self.slots.retain(|id, _| self.mounted.contains_key(id));
        f.pending |= self.frame.take().is_some_and(|f| f.pending);
    }
    fn slot(&mut self, id: IconId) -> &mut Slot {
        let on = self
            .mounted
            .get(&id)
            .or_else(|| self.previous.get(&id))
            .copied()
            .unwrap_or(false);
        self.slots.entry(id).or_insert_with(|| Slot {
            active: Tween::at(f32::from(on)),
            kick: Tween::at(1.),
            ..Default::default()
        })
    }
    pub fn hover(&mut self, id: IconId, inside: bool) {
        let s = self.slot(id);
        s.inside = inside;
        if !inside {
            s.down = false;
        }
    }
    pub fn press(&mut self, id: IconId) {
        self.slot(id).down = true;
    }
    pub fn release(&mut self) -> bool {
        let mut changed = false;
        for s in self.slots.values_mut() {
            changed |= s.down;
            s.down = false;
        }
        changed
    }
    pub fn leave(&mut self) {
        for s in self.slots.values_mut() {
            s.inside = false;
            s.down = false;
        }
    }
    pub fn kick(&mut self, id: IconId) {
        self.slot(id).kick = Tween::default();
    }
    pub fn pose(&mut self, id: IconId, on: bool) -> Pose {
        self.mounted.insert(id, on);
        let prev = self.previous.get(&id).copied().unwrap_or(on);
        if prev != on && !self.slots.contains_key(&id) {
            self.slot(id).active = Tween::at(f32::from(prev));
        }
        let Some(s) = self.slots.get_mut(&id) else {
            return Pose {
                active: f32::from(on),
                ..Default::default()
            };
        };
        let f = self.frame.as_mut().expect("图标须在 render 内采样");
        let pose = Pose {
            hover: s.hover.to(f32::from(s.inside), 115, f),
            press: s.press.to(f32::from(s.down), 85, f),
            active: s.active.to(f32::from(on), 175, f),
            kick: s
                .kick
                .sample(1., if id.1 == "save" { 780 } else { 370 }, f, |v| v),
        };
        if !(s.inside
            || s.down
            || s.hover.running()
            || s.press.running()
            || s.active.running()
            || s.kick.running())
        {
            self.slots.remove(&id);
        }
        pose
    }
}
/// 竖签只占一次版面。临展只改变 visual，钉住时从当前视觉宽度接力，
/// reserved 自己追到同一终点；不把浮层的瞬时宽度写回偏好。
#[derive(Default)]
pub struct TabRailMotion {
    pub reserved: Tween,
    pub visual: Tween,
    pub axis_mix: Tween,
}
impl TabRailMotion {
    fn sample(&mut self, reserved: f32, visual: f32, direct: bool, f: &mut Frame) {
        let axis = f32::from(reserved > 0.);
        let switch = axis != self.axis_mix.target;
        let ms = if direct {
            0
        } else if switch {
            200
        } else {
            165
        };
        self.axis_mix.to(axis, if direct { 0 } else { 200 }, f);
        self.reserved.to(reserved, ms, f);
        let hover = !direct && !switch && reserved == 44. && self.reserved.value() == 44.;
        self.visual.to(visual, if hover { 130 } else { ms }, f);
    }
}
pub const SIDE: f32 = 268.;
#[derive(Default)]
pub struct Ui {
    pub bars_open: Tween,
    pub launcher_width: Tween,
    pub tab_rail: TabRailMotion,
    pub mods_entry: Tween,
    pub chrome_open: Tween,
    initialized: bool,
    pub drawer: Tween,
    pub rail: Tween,
    pub mode: Tween,
    // 当前标签共用一条连续进度：0 为阅览/单页，1 为源码/双页。切签本身不播放模式动画。
    pub segment: Tween,
    // 页面布局弹层和设置使用独立进度，不把当前书的单双页写进新文档默认值。
    pub page_choices: [Tween; 3],
    pub image_choices: [Tween; 3],
    pub escape_choice: Tween,
    pub ebook_choice: Tween,
    pub appearance: Tween,
    pub studio_face: Tween,
    segment_tab: Option<TabId>,
    pub toolbar: std::cell::RefCell<overlays::context::ToolbarTransition>,
    pub tool_pop: Tween,
    pub pdf_tools: Tween,
    pub desk: Tween,
    pub detach: Tween,
    pub dock: Tween,
    pub overlay: Tween,
    pub selection: Tween,
    pub notice: Tween,
    pub icons: std::cell::RefCell<Icons>,
    pub sheets: Sheets,
    last_modal: Option<Modal>,
    switches: Vec<(Cmd, Tween)>,
}
impl Ui {
    pub fn new(c: &WindowPrefs) -> Self {
        let minimap = c.minimap_rail;
        Self {
            chrome_open: Tween::at(1.),
            bars_open: Tween::at(f32::from(!c.bars_collapsed)),
            mods_entry: Tween::at(1.),
            rail: Tween::at(f32::from(minimap)),
            tool_pop: Tween::at(1.),
            ..Self::default()
        }
    }
    pub fn switch(&self, cmd: Cmd, on: bool) -> f32 {
        // 插件页严格按 installed 的下标建槽。其他设置页只有固定数量的开关。
        let slot = if let Cmd::Toggle(i) = cmd {
            self.switches.get(i).filter(|(key, _)| *key == cmd)
        } else {
            self.switches.iter().find(|(key, _)| *key == cmd)
        };
        slot.map_or(f32::from(on), |(_, v)| v.value())
    }
    // 只在当前设置页保留槽位；首次挂载直接显示真实开关状态，不做假切换。
    fn toggles(
        &mut self,
        page: Option<SettingsPage>,
        cx: &Context<WorkspaceWindow>,
        frame: &mut Frame,
    ) {
        let c = prefs(cx);
        let mut index = 0;
        let mut update = |cmd, on: bool| {
            let end = f32::from(on);
            if self.switches.get(index).is_none_or(|(key, _)| *key != cmd) {
                self.switches.truncate(index);
                self.switches.push((cmd, Tween::at(end)));
            }
            self.switches[index].1.to(end, 140, frame);
            index += 1;
        };
        match page {
            Some(SettingsPage::Appearance) => {
                update(Cmd::Prefer(Preference::WindowShadow), c.window_shadow);
                update(Cmd::Prefer(Preference::ReduceMotion), c.reduce_motion)
            }
            Some(SettingsPage::Reading) => {
                update(
                    Cmd::Prefer(Preference::RotationZoom),
                    c.pictures.keep_rotation_zoom,
                );
                update(
                    Cmd::Prefer(Preference::HoverThumbnail),
                    c.pictures.hover_thumbnail,
                );
                update(
                    Cmd::Prefer(Preference::OnlineMap),
                    c.pictures.map_online_enabled,
                );
                update(Cmd::Prefer(Preference::FileZoom), c.pictures.keep_file_zoom);
                update(Cmd::Wrap, c.source_word_wrap);
                update(Cmd::LineNumbers, c.reading_line_numbers);
                update(Cmd::MarkdownLimitImages, c.markdown_limit_images);
                update(
                    Cmd::Prefer(Preference::FullscreenHover),
                    c.fullscreen_bottom_bar_hover,
                );
                update(Cmd::AutoHud, c.show_hud_on_page_change);
                update(
                    Cmd::Prefer(Preference::ToolbarCollapseButton),
                    c.show_toolbar_collapse_button,
                );
                update(
                    Cmd::Prefer(Preference::HudCollapseButton),
                    c.show_hud_collapse_button,
                );
                update(Cmd::ToolbarCounter, c.show_toolbar_page_counter);
                update(
                    Cmd::Prefer(Preference::OutlineTicks),
                    c.show_scrollbar_outline_ticks,
                );
                update(
                    Cmd::Prefer(Preference::RememberZoom),
                    c.pictures.remember_file_zoom,
                );
                update(
                    Cmd::Prefer(Preference::BoundaryHint),
                    c.pictures.show_boundary_hint,
                );

                update(Cmd::Swap, c.swap_wheel_zoom);
                update(Cmd::FreeAnchor, c.free_zoom_anchor);
            }
            Some(SettingsPage::System) => {
                update(
                    Cmd::Prefer(Preference::DoubleClickClose),
                    c.double_click_close,
                );
                update(
                    Cmd::Prefer(Preference::RouteWorkspaces),
                    app(cx).config.route_workspaces,
                );
                update(
                    Cmd::Prefer(Preference::Minimize),
                    app(cx).config.minimize_to_tray,
                );
                update(Cmd::Prefer(Preference::Close), app(cx).config.close_to_tray);
                update(Cmd::Prefer(Preference::Autostart), app(cx).config.autostart);
            }
            Some(SettingsPage::Mods) => {
                for (i, item) in app(cx).mods.catalog.installed.iter().enumerate() {
                    update(Cmd::Toggle(i), item.plugin.enabled);
                }
            }
            Some(SettingsPage::About) => update(
                Cmd::Update(updates::Action::AutoCheck),
                app(cx).config.check_updates,
            ),
            Some(
                SettingsPage::Components
                | SettingsPage::Associations
                | SettingsPage::Workbench
                | SettingsPage::Shortcuts,
            )
            | None => {}
        }
        self.switches.truncate(index);
    }
}
impl WorkspaceWindow {
    pub fn animate_ui(&mut self, frame: &mut Frame, cx: &Context<WorkspaceWindow>) {
        let active = self.nav.reading();
        let reading = active.is_some();
        // 只对用户开关做动画，切换焦点不能改变其它栏的宽度。
        let mini = f32::from(self.preferences(cx).minimap_rail);
        let has_select = self.supports(Cmd::Hand(false), cx);
        let tabs = self.preferences(cx).tabs;
        // 先清理策略/临展，再采样，最后只解一次几何。避免先让 WebView 避让旧浮层。
        self.extensions.bar.sync(self.preferences(cx).extension_bar);
        let reserved = self.tab_span(cx);
        if reserved != 44.
            || (!tabs.hover_expand && self.searches.active != Some(SearchTarget::Tabs))
            || self.frame.bare
        {
            self.tab_ui.floating = false;
            self.tab_ui.tip = None;
        }
        let visual = if self.tab_ui.floating {
            tabs.width.into()
        } else {
            reserved
        };
        let launcher = self.launcher_span(cx);
        let expand = !self.bars_collapsed(cx);
        let editing_pdf = self.editing_pdf(cx).is_some();
        let target = active.map_or(0., |id| {
            let e = tab(cx, id);
            f32::from(e.picture().map_or_else(
                || e.mode() == ViewMode::Source,
                |p| p.spread.mode == PageLayoutMode::Double,
            ))
        });
        let ui = &mut self.ui;
        if active != ui.segment_tab {
            ui.segment_tab = active;
            ui.segment = Tween::at(target);
            ui.toolbar.get_mut().reset();
        }
        ui.segment.to(target, 175, frame);
        let c = prefs(cx);
        // 两格跨度时压低回弹，避免越过胶囊边界；快速连点从当前采样值掉头。
        let duration = if ui.last_modal == Some(self.modal) {
            175
        } else {
            0
        };
        let spring = |t: f32| {
            let x = t - 1.;
            1. + x * x * (1.54 * x + 0.54)
        };
        ui.appearance
            .sample(mode_index(c) as f32, duration, frame, spring);
        if let Some(draft) = &self.studio {
            ui.studio_face
                .sample(f32::from(draft.dark), duration, frame, spring);
        }
        let menu = self.modal == Modal::ViewMenu;
        ui.ebook_choice.to(
            c.ebook_engine as u8 as f32,
            if ui.last_modal == Some(Modal::Settings) {
                175
            } else {
                0
            },
            frame,
        );
        let spread = active
            .filter(|_| menu)
            .and_then(|id| tab(cx, id).pdf())
            .map_or_else(|| Spread::pages(c), |s| s.spread);
        let page = [
            spread.mode == PageLayoutMode::Double,
            spread.order == SpreadOrder::RightToLeft,
            c.scroll_mode == ScrollMode::Paged,
        ];
        let image = [
            c.pictures.classic_bar,
            c.pictures.layout == PageLayoutMode::Double,
            c.pictures.order == SpreadOrder::RightToLeft,
        ];
        // 弹层第一次出现即就位，避免将默认排布与当前文档之间的差异误演成一次点击。
        let settings = self.modal == Modal::Settings && self.settings_page == SettingsPage::Reading;
        let duration = if ui.last_modal == Some(self.modal) && (menu || settings) {
            175
        } else {
            0
        };
        ui.escape_choice.to(
            f32::from(c.escape_action == config::EscapeAction::CloseWindow),
            duration,
            frame,
        );
        for (track, second) in ui
            .page_choices
            .iter_mut()
            .zip(page)
            .chain(ui.image_choices.iter_mut().zip(image))
        {
            track.to(f32::from(second), duration, frame);
        }
        ui.pdf_tools.enter(editing_pdf, 145, frame);
        ui.tab_rail.sample(
            reserved,
            visual,
            !ui.initialized || self.tab_ui.width.is_some(),
            frame,
        );
        if !ui.initialized {
            ui.launcher_width = Tween::at(launcher);
            ui.bars_open = Tween::at(f32::from(expand));
            ui.initialized = true;
        }
        ui.launcher_width
            .to(launcher, if launcher > 0. { 175 } else { 145 }, frame);
        ui.bars_open
            .to(f32::from(expand), if expand { 190 } else { 165 }, frame);
        ui.mods_entry.to(1., 280, frame);
        let side = f32::from(self.side && !self.clean);

        // 主页不再画正文，保留返回时的可用宽度，避免切回时重跑两侧入场。
        if let Some(id) = active {
            // 在线图集没有本地文件树。直接让出整块画布，不显示空侧栏；
            // 保留 self.side，切回本地标签时恢复原有开关。
            if tab(cx, id).picture().is_some_and(|p| p.online()) {
                ui.drawer = Tween::at(0.);
            } else {
                ui.drawer.to(side, 175, frame);
            }
            ui.rail.to(mini, 170, frame);
        } else {
            ui.drawer = Tween::at(side);
            ui.rail = Tween::at(mini);
        }
        // 无文字层时隐藏第一个槽位，背板跟随实际热区而非 PDF 的固定下标。
        let mode = if self.pen {
            1. + f32::from(has_select)
        } else {
            f32::from(self.hand && has_select)
        };
        if ui.mode.target != mode {
            ui.tool_pop = Tween::default();
        }
        ui.mode.to(mode, 175, frame);
        ui.tool_pop.sample(1., 150, frame, |t| t);
        ui.desk.enter(!reading, 160, frame);
        ui.icons.get_mut().begin(frame);
        ui.sheets.update(self.modal, self.settings_page, frame);
        if ui.last_modal != Some(self.modal) {
            ui.overlay = Tween::default();
            ui.last_modal = Some(self.modal);
        }
        ui.overlay.enter(
            !matches!(self.modal, Modal::None | Modal::Settings | Modal::Palette),
            150,
            frame,
        );
        ui.toggles(
            (self.modal == Modal::Settings || ui.sheets.settings.alpha.value() > 0.)
                .then_some(self.settings_page),
            cx,
            frame,
        );
    }
    pub fn sidebar_width(&self) -> f32 {
        if self.split.is_some() {
            return 0.;
        }
        SIDE * self.ui.drawer.value()
    }
    #[cfg(feature = "smoke")]
    pub fn rail_width(&self) -> f32 {
        rail::width(self.ui.rail.value())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_sweeps_without_waking_reduced_motion() {
        let start = Instant::now();
        for (ms, expected) in [(0, 0.), (750, 1.), (1500, 0.)] {
            let mut frame = Frame::new(start + Duration::from_millis(ms), false);
            assert!((frame.sweep(start) - expected).abs() < 0.0001);
            assert!(frame.pending);
        }
        let mut reduced = Frame::new(start, true);
        assert_eq!(reduced.sweep(start), 0.5);
        assert!(!reduced.pending);
    }
    #[test]
    fn exact_end_and_idle_never_schedule_frames() {
        let now = Instant::now();
        let mut v = Tween::default();
        let mut at = |ms, target, expected, pending| {
            let mut f = Frame::new(now + Duration::from_millis(ms), false);
            assert_eq!(v.to(target, 140, &mut f), expected);
            assert_eq!(f.pending, pending);
        };
        at(0, 0., 0., false);
        at(1, 1., 0., true);
        at(71, 1., 0.875, true);
        at(141, 1., 1., false);
        at(2000, 1., 1., false);
        at(2001, 0., 1., true);
        at(3000, 0., 0., false);
    }
    #[test]
    fn interrupt_and_reduce_motion() {
        let start = Instant::now();
        let mut v = Tween::default();
        v.to(1., 150, &mut Frame::new(start, false));
        let now = start + Duration::from_millis(75);
        assert_eq!(v.to(0., 150, &mut Frame::new(now, false)), 0.875);
        let mut f = Frame::new(now, true);
        assert_eq!(v.to(1., 150, &mut f), 1.);
        assert!(!f.pending);
    }

    #[test]
    fn old_curve_and_duration_control_the_turning_point() {
        let t = Instant::now();
        let mut v = Tween::default();
        let mut at = |ms, target, duration, curve| {
            v.sample(
                target,
                duration,
                &mut Frame::new(t + Duration::from_millis(ms), false),
                curve,
            )
        };
        assert_eq!(at(0, 1., 200, ease_out_cubic), 0.);
        assert_eq!(at(100, 0., 140, |x| x), 0.875);
        assert_eq!(at(170, 1., 200, ease_out_cubic), 0.4375);
    }
    #[test]
    fn sheets_reverse_in_place_and_keep_the_same_scrim() {
        use SettingsPage::*;
        let start = Instant::now();
        let mut sheets = Sheets::default();
        let mut at = |ms, modal, page, reduced| {
            let mut frame = Frame::new(start + Duration::from_millis(ms), reduced);
            sheets.update(modal, page, &mut frame);
            (
                sheets.settings.alpha.value(),
                sheets.settings.y.value(),
                sheets.shade.value(),
                sheets.tab.value(),
                frame.pending,
            )
        };
        assert_eq!(
            at(0, Modal::Settings, Appearance, false),
            (0., 10., 0., 0., true)
        );
        let open = at(90, Modal::Settings, Appearance, false);
        assert_eq!(open, at(90, Modal::None, Appearance, false));
        let exit = at(135, Modal::None, Appearance, false);
        assert!(exit.0 < open.0 && exit.1 > open.1);
        assert_eq!(exit, at(135, Modal::Settings, Appearance, false));
        assert_eq!(
            at(350, Modal::Settings, Appearance, false),
            (1., 0., 1., 0., false)
        );
        at(350, Modal::Settings, Mods, false);
        let half = at(400, Modal::Settings, Mods, false);
        assert_eq!(half, at(400, Modal::Settings, Appearance, false));
        assert_eq!(at(410, Modal::Palette, Appearance, false).2, 1.);
        assert_eq!(
            at(411, Modal::Settings, System, true),
            (1., 0., 1., 2., false)
        );
        assert_eq!(at(412, Modal::None, System, true), (0., 8., 0., 2., false));
    }
    #[test]
    fn independent_instances_release_and_idle() {
        let t = Instant::now();
        let mut pool = Icons::default();
        let a = IconId("toolbar", "note", 0);
        let b = IconId("selection", "note", 0);
        let at = |pool: &mut Icons, ms, on, reduced| {
            let mut f = Frame::new(t + Duration::from_millis(ms), reduced);
            pool.begin(&f);
            let pair = (pool.pose(a, on), pool.pose(b, false));
            pool.end(&mut f);
            (pair.0, pair.1, f.pending)
        };
        let (first, _, pending) = at(&mut pool, 0, true, false);
        assert!(!pending && first.active == 1.);
        pool.hover(a, true);
        pool.press(a);
        assert!(at(&mut pool, 1, true, false).2);
        assert_eq!(at(&mut pool, 100, true, false).0.press, 1.);
        pool.release();
        pool.hover(a, false);
        pool.hover(b, true);
        at(&mut pool, 101, false, false);
        let (left, right, pending) = at(&mut pool, 130, false, false);
        assert!(
            pending
                && left.hover > 0.
                && right.hover > 0.
                && left.active > 0.
                && right.active == 0.
        );
        assert!(!at(&mut pool, 400, false, false).2);
        pool.leave();
        pool.kick(a);
        at(&mut pool, 401, false, false);
        assert!(!at(&mut pool, 900, false, false).2 && pool.slots.is_empty());
        pool.kick(a);
        let (a, _, pending) = at(&mut pool, 910, true, true);
        assert_eq!(a.active, 1.);
        assert!(!pending && pool.slots.is_empty());
    }
}

#[test]
fn tab_motion_floats_without_reserving_then_pins_in_place() {
    let now = Instant::now();
    let mut rail = TabRailMotion::default();
    let mut sample = |ms, reserved, visual, direct| {
        rail.sample(
            reserved,
            visual,
            direct,
            &mut Frame::new(now + Duration::from_millis(ms), false),
        );
        (
            rail.reserved.value(),
            rail.visual.value(),
            rail.axis_mix.value(),
        )
    };
    assert_eq!(sample(0, 44., 44., true), (44., 44., 1.));
    sample(1, 44., 240., false);
    assert_eq!(sample(131, 44., 240., false), (44., 240., 1.));
    assert_eq!(sample(132, 240., 240., false), (44., 240., 1.));
    let (r, v, _) = sample(175, 240., 240., false);
    assert!(r > 44. && r < 240. && v == 240.);
    assert_eq!(sample(180, 325., 325., true), (325., 325., 1.));
    sample(181, 0., 0., false);
    let (r, v, a) = sample(281, 0., 0., false);
    assert!(r > 0. && r == v && a > 0. && a < 1.);
    assert_eq!(sample(381, 0., 0., false), (0., 0., 0.));
}
