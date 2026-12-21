//! 窗口微动效。这里没有“每 16ms 唤醒”的时钟：事件产生第一帧，未结束的
//! 插值才向合成器借下一帧。窗口被遮挡、掉帧后按真实时间追上，不补画历史帧。
//! 正文惯性仍由 motion 处理；界面和纸面共享同一个 Instant，命中区也用本帧尺寸。
use super::*;

pub fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}
pub fn ease_out_quint(t: f32) -> f32 {
    1. - (1. - t).powi(5)
}
pub fn ease_out_back(t: f32) -> f32 {
    // 仅给图标的变换使用；不让回弹越出布局边界或透明度区间。
    let x = t - 1.;
    1. + x * x * (2.70158 * x + 1.70158)
}

/// 合并同一窗口内的请求。即便抽屉、开关与弹窗同时运动，也只注册一次回调。
pub struct Frame {
    pub now: Instant,
    reduced: bool,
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
}

/// 一个槽只驱动一个连续属性（或共享进度的一组属性）。from/target 是逻辑值，
/// 不必限于 0..1，例如分段控件可直接用 0、1、2 三个位置。
#[derive(Default)]
pub struct Tween {
    from: f32,
    target: f32,
    value: f32,
    start: Option<Instant>,
}
impl Tween {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            value,
            start: None,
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
            if elapsed >= Duration::from_millis(ms) {
                *self = Self::at(self.target);
            } else {
                let t = elapsed.as_secs_f32() * 1000. / ms as f32;
                self.value = self.from + (self.target - self.from) * curve(t);
            }
        }
        if target != self.target {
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

pub const SIDE: f32 = 268.;
#[derive(Default)]
pub struct Ui {
    pub drawer: Tween,
    pub rail: Tween,
    pub mode: Tween,
    pub tool_pop: Tween,
    pub desk: Tween,
    pub overlay: Tween,
    pub selection: Tween,
    pub notice: Tween,
    pub hover: Tween,
    // 同一命令在标题栏、工具栏可能有不同按钮，不能同时亮起。
    pub hot: Option<(&'static str, Cmd)>,
    inside: bool,
    last_modal: Option<Modal>,
    switches: Vec<(Cmd, Tween)>,
}
impl Ui {
    pub fn new(minimap: bool) -> Self {
        Self {
            rail: Tween::at(f32::from(minimap)),
            tool_pop: Tween::at(1.),
            ..Self::default()
        }
    }
    pub fn switch(&self, cmd: Cmd, on: bool) -> f32 {
        self.switches
            .iter()
            .find(|(key, _)| *key == cmd)
            .map_or(f32::from(on), |(_, v)| v.value())
    }
    pub fn hover(&mut self, name: &'static str, cmd: Cmd, inside: bool) {
        let key = Some((name, cmd));
        if inside && self.hot != key {
            self.hot = key;
            self.hover = Tween::default();
        }
        if self.hot == key {
            self.inside = inside;
        }
    }
    pub fn leave(&mut self) {
        self.inside = false;
    }
    // 只在当前设置页保留槽位；首次挂载直接显示真实开关状态，不做假切换。
    fn toggles(&mut self, page: Option<SettingsPage>, cx: &App, frame: &mut Frame) {
        let c = &app(cx).config;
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
            Some(SettingsPage::Reading) => {
                update(Cmd::Invert, c.dark_invert);
                update(Cmd::Swap, c.swap_wheel_zoom);
                update(Cmd::FreeAnchor, c.free_zoom_anchor);
            }
            Some(SettingsPage::System) => {
                update(Cmd::Prefer(Preference::Minimize), c.minimize_to_tray);
                update(Cmd::Prefer(Preference::Close), c.close_to_tray);
                update(Cmd::Prefer(Preference::Autostart), c.autostart);
            }
            Some(SettingsPage::Mods) => {
                for (i, item) in app(cx).mods.catalog.installed.iter().enumerate() {
                    update(Cmd::Toggle(i), item.plugin.enabled);
                }
            }
            None => {}
        }
        self.switches.truncate(index);
    }
}
impl WorkspaceWindow {
    pub fn animate_ui(&mut self, frame: &mut Frame, cx: &App) {
        let reading = self.nav.reading().is_some();
        let ui = &mut self.ui;
        let side = f32::from(self.side && !self.clean);
        let mini = f32::from(app(cx).config.minimap_rail);
        // 主页不再画正文，保留返回时的可用宽度，避免切回时重跑两侧入场。
        if reading {
            ui.drawer.to(side, 175, frame);
            ui.rail.to(mini, 170, frame);
        } else {
            ui.drawer = Tween::at(side);
            ui.rail = Tween::at(mini);
        }
        let mode = if self.pen { 2. } else { f32::from(self.hand) };
        if ui.mode.target != mode {
            ui.tool_pop = Tween::default();
        }
        ui.mode.to(mode, 150, frame);
        ui.tool_pop.sample(1., 150, frame, |t| t);
        ui.desk.enter(!reading, 160, frame);
        ui.hover
            .sample(f32::from(ui.inside), 125, frame, ease_out_quint);
        if !ui.inside && !ui.hover.running() {
            ui.hot = None;
        }
        if ui.last_modal != Some(self.modal) {
            ui.overlay = Tween::default();
            ui.last_modal = Some(self.modal);
        }
        ui.overlay.enter(self.modal != Modal::None, 150, frame);
        ui.toggles(
            (self.modal == Modal::Settings).then_some(self.settings_page),
            cx,
            frame,
        );
    }
    pub fn sidebar_width(&self) -> f32 {
        SIDE * self.ui.drawer.value()
    }
    pub fn rail_width(&self) -> f32 {
        rail::width(self.ui.rail.value())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
