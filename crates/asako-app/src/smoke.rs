//! 隐藏 HWND，内部派发 GPUI 事件。只操作入口准备的临时书籍，不修改用户配置或系统剪贴板。
use super::*;
use gpui::{
    Entity, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    ScrollEvent,
};
use std::{cell::Cell, rc::Rc};
pub const SETTINGS: usize = 0;
pub const CLOSE: usize = 1;
pub const PALETTE: usize = 2;
pub type Probes = Rc<[Cell<Bounds<Pixels>>; 3]>;
impl WorkspaceWindow {
    /// 记录最终排版结果，不用布局公式自身来证明布局正确。
    pub fn probe(&self, index: usize) -> impl IntoElement + use<> {
        let probes = self.probes.clone();
        // 绝对定位的原点是父级边框内缘，探针向外扩回 1px，记录完整外框。
        gpui::canvas(
            move |bounds, _, _| probes[index].set(bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .inset(px(-1.))
    }
}
struct Check {
    root: Entity<WorkspaceWindow>,
    ok: Rc<Cell<bool>>,
    start: Instant,
    stage: usize,
    events: usize,
    since: Instant,
    geometry: [Bounds<Pixels>; 2],
    palette_top: Pixels,
    bookmark: Option<Bookmark>,
    transfer: Option<(TabId, Arc<DocumentMetadata>, ViewportState, Key, Image)>,
}

pub fn run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let now = Instant::now();
    let check = Check {
        root: cx.entity(),
        ok,
        start: now,
        stage: 0,
        events: 0,
        since: now,
        geometry: Default::default(),
        palette_top: px(0.),
        bookmark: None,
        transfer: None,
    };
    // 隐藏窗口不依赖 WM_PAINT 或显示器 VSync。只生成 GPUI 场景，绝不 present / activate。
    let handle = w.window_handle();
    cx.spawn(async move |_, cx| {
        let mut check = check;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(4))
                .await;
            let result = handle.update(cx, |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
                check.step(w, cx)
            });
            if !matches!(result, Ok(false)) {
                break;
            }
        }
    })
    .detach();
}
fn shortcut(w: &mut Window, cx: &mut App, key: &'static str) {
    w.dispatch_event(
        PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
}
fn press(
    w: &mut Window,
    cx: &mut App,
    position: Point<Pixels>,
    button: MouseButton,
    click_count: usize,
) {
    w.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button,
            click_count,
            ..Default::default()
        }),
        cx,
    );
}
fn release(w: &mut Window, cx: &mut App, position: Point<Pixels>, click_count: usize) {
    w.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        }),
        cx,
    );
}
fn scroll(w: &mut Window, cx: &mut App, control: bool, lines: f32) {
    let p = w.viewport_size();
    w.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: point(
                (p.width - px(rail::width(f32::from(app(cx).config.minimap_rail)))) / 2. + px(43.),
                px(78.) + (p.height - px(78.)) / 2.,
            ),
            delta: ScrollDelta::Lines(point(0., lines / (motion::notches(1., false) as f32))),
            modifiers: Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        }),
        cx,
    );
}
impl Check {
    fn step(&mut self, w: &mut Window, cx: &mut App) -> bool {
        match self.check(w, cx) {
            Ok(false) if self.start.elapsed() < Duration::from_secs(25) => {
                return false;
            }
            Ok(true) => {
                self.ok.set(true);
                w.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("ctrl-q").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            }
            result => {
                eprintln!(
                    "smoke 阶段 {} 失败：{result:?}，{:?}",
                    self.stage,
                    self.root.read(cx).message
                );
                cx.quit();
            }
        }
        true
    }
    fn check(&mut self, w: &mut Window, cx: &mut App) -> anyhow::Result<bool> {
        use anyhow::ensure;
        let root = self.root.read(cx);
        #[cfg(windows)]
        {
            ensure!(app(cx).tray.is_none() && app(cx).test, "测试隔离失效");
            let hwnd = tray::native(w).ok_or_else(|| anyhow::anyhow!("没有 HWND"))?;
            ensure!(
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) } == 0,
                "冒烟窗口必须隐藏"
            );
        }
        if root.loading > 0 {
            return Ok(false);
        }
        ensure!(root.message.is_none(), "打开失败：{:?}", root.message);
        let id = root
            .nav
            .active
            .ok_or_else(|| anyhow::anyhow!("无活动标签"))?;
        let s = doc(cx, id);
        ensure!(s.error.is_none(), "{:?}", s.error);
        match self.stage {
            0 => {
                ensure!(root.nav.tabs.len() == 2, "请提供两本 PDF");
                if s.painted.is_empty() {
                    return Ok(false);
                }
                println!(
                    "{} 页，隐藏窗口至 Base 场景 {:.1} ms",
                    s.meta.pages.len(),
                    self.start.elapsed().as_secs_f64() * 1000.
                );
                // 在 GPUI 内派发带小数的触控板输入，验证没有复用鼠标步进或延迟插值。
                let position = point(px(300.), px(265.));
                let y = s.view.scroll_y;
                for (dy, phase) in [
                    (-12.5, gpui::TouchPhase::Started),
                    (-13.25, gpui::TouchPhase::Moved),
                    (0., gpui::TouchPhase::Ended),
                ] {
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position,
                            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                            touch_phase: phase,
                            ..Default::default()
                        }),
                        cx,
                    );
                    let s = doc(cx, id);
                    if phase != gpui::TouchPhase::Ended {
                        let expected = if phase == gpui::TouchPhase::Started {
                            12.5
                        } else {
                            25.75
                        };
                        ensure!(
                            s.view.scroll_y == y + expected && s.motion.is_none(),
                            "触控板非 1:1"
                        );
                    }
                }
                let s = doc(cx, id);
                ensure!(
                    s.view.scroll_y == y + 25.75 && s.motion.is_none(),
                    "触控板 Ended 追加了惯性"
                );
                let z = s.view.zoom();
                scroll(w, cx, false, -1.);
                for (phase, delta) in [
                    (gpui::TouchPhase::Started, 0.),
                    (gpui::TouchPhase::Moved, 0.25),
                    (gpui::TouchPhase::Ended, 0.),
                ] {
                    w.dispatch_event(
                        PlatformInput::Pinch(gpui::PinchEvent {
                            position,
                            delta,
                            phase,
                            ..Default::default()
                        }),
                        cx,
                    );
                    let s = doc(cx, id);
                    ensure!(
                        s.motion.is_none()
                            && s.view.zoom()
                                == if phase == gpui::TouchPhase::Started {
                                    z
                                } else {
                                    z * 1.25
                                },
                        "原生捏合未直接跟手"
                    );
                }
                scroll(w, cx, false, -1.);
                press(w, cx, position, MouseButton::Left, 1);
                release(w, cx, position, 1);
                ensure!(
                    doc(cx, id).motion.is_none() && doc(cx, id).selection.start.is_none(),
                    "点击未刹停或残留选区"
                );
                println!("像素流 1:1、Ended 无二次惯性、原生捏合与点击刹停 OK");
                self.since = Instant::now();
                self.stage = 1;
            }
            1 => {
                let y = s.view.scroll_y;
                scroll(w, cx, false, -1.);
                ensure!(doc(cx, id).view.scroll_y > y, "普通滚轮未滚动");
                self.events += 1;
                if self.events == 24 {
                    println!(
                        "24 帧输入+绘制回调 {:.1} ms",
                        self.since.elapsed().as_secs_f64() * 1000.
                    );
                    let z = doc(cx, id).view.zoom();
                    scroll(w, cx, true, 3.);
                    ensure!(doc(cx, id).view.zoom() > z, "Ctrl 缩放失败");
                    scroll(w, cx, true, -1.);
                    let s = doc(cx, id);
                    let t = Instant::now();
                    ensure!(
                        s.displayed_at(t + Duration::from_millis(5)).zoom()
                            < s.displayed_at(t).zoom(),
                        "反滚仍在放大"
                    );
                    self.root.update(cx, |this, cx| this.act(Cmd::Swap, w, cx));
                    let v = doc(cx, id).view.clone();
                    scroll(w, cx, true, -1.);
                    let s = doc(cx, id);
                    ensure!(
                        s.view.zoom() == v.zoom() && s.view.scroll_y > v.scroll_y,
                        "反转滚动失败"
                    );
                    // 隐藏窗口可没有 VSync。用与绘制一致的采样器指定时刻，验证中途
                    // 到达的输入会从可见位置起步，且超时后精确停在目标。
                    let s = edit(cx, id);
                    let target = s.view.clone();
                    ensure!(
                        s.frame(Instant::now() + Duration::from_millis(281)) == target
                            && s.motion.is_none()
                    );
                    let (x, y, _) = s.dimensions;
                    let page = s
                        .layout
                        .visible(s.view.scroll_y + y / 2., 1., s.view.zoom())
                        .start;
                    let anchor = |s: &DocumentSession, v: &ViewportState| {
                        let p = s.layout.page_rect(page, v.zoom());
                        (
                            (v.scroll_x + x / 2. + 43. - p.x) / v.zoom(),
                            (v.scroll_y + y / 2. - p.y) / v.zoom(),
                        )
                    };
                    // 窄页默认居中，偏心锚点需用“自由锚点”路径验证。
                    if s.layout.bounds(s.view.zoom()).width <= x {
                        ensure!(s.view.scroll_x == (s.layout.bounds(s.view.zoom()).width - x) / 2.);
                    }
                    let old = anchor(s, &s.view);
                    self.root
                        .update(cx, |this, cx| this.act(Cmd::FreeAnchor, w, cx));
                    scroll(w, cx, false, 150.);
                    let s = doc(cx, id);
                    let middle = anchor(
                        s,
                        &s.displayed_at(Instant::now() + Duration::from_millis(35)),
                    );
                    ensure!(
                        (middle.0 - old.0).abs() < 0.01 && (middle.1 - old.1).abs() < 0.01,
                        "中间帧锚点漂移 {old:?} → {middle:?}"
                    );
                    ensure!(
                        s.view.zoom() <= target.zoom() * 1.721,
                        "超大合包突破缩放尾程"
                    );
                    // 不能靠单个合包直达 6400%。按真实阻尼时长逐段采样，保留末段动画交给绘制。
                    let s = edit(cx, id);
                    for _ in 0..16 {
                        if s.view.zoom() == MAX_ZOOM {
                            break;
                        }
                        s.frame(Instant::now() + Duration::from_millis(250));
                        s.zoom_wheel((x / 2. + 43., y / 2.), 720., Instant::now());
                    }
                    let v = &s.view;
                    let new = anchor(s, v);
                    ensure!(
                        v.zoom() == 64.
                            && (new.0 - old.0).abs() < 0.01
                            && (new.1 - old.1).abs() < 0.01,
                        "6400% 锚点漂移：{old:?} → {new:?}"
                    );
                    self.stage = 2;
                    self.since = Instant::now();
                }
            }
            2 => {
                let visible = s
                    .painted
                    .iter()
                    .filter(|k| matches!(k.0.layer, Layer::Detail(t) if t.level == Level::for_scale(s.view.zoom()*s.dimensions.2)))
                    .count();
                if s.motion.is_some() || visible == 0 {
                    return Ok(false);
                }
                let key = s
                    .painted
                    .iter()
                    .find(|k| matches!(k.0.layer, Layer::Detail(t) if t.level == Level::for_scale(s.view.zoom()*s.dimensions.2)))
                    .copied().unwrap();
                ensure!(s.pending(&key).is_none(), "已交付的键仍在 issued 表中");
                let (meta, view) = (s.meta.clone(), s.view.clone());
                // 同一主线程回合内改变 LOD 并立即画一帧，后端还没有机会交付新图。
                // 旧级中心块必须以新的页内坐标出现，接着还原供拆窗复用测试。
                let center = (s.dimensions.0 / 2., s.dimensions.1 / 2.);
                let token = s.content_gen.current();
                edit(cx, id).pinch(center, 0.625, Instant::now());
                w.refresh();
                w.draw(cx).clear(cx);
                ensure!(
                    token.is_current() && doc(cx, id).painted.contains(&key),
                    "缩放丢失相邻级接力"
                );
                // 同一主线程回合再滚半个像素，交集内的旧工单不能撤回或重投。
                let pending: Vec<_> = doc(cx, id)
                    .pending_tiles()
                    .map(|(k, t)| (*k, t.clone()))
                    .collect();
                edit(cx, id).pixels((0., 0.5));
                w.refresh();
                w.draw(cx).clear(cx);
                let s = doc(cx, id);
                let mut kept = 0;
                for (k, ticket) in &pending {
                    if s.pending(k).is_some() {
                        ensure!(!ticket.withdrawn(), "同键撤回重投");
                        kept += 1;
                    }
                }
                ensure!(kept > 0 && token.is_current(), "视口交集未保留");
                println!(
                    "同页相邻倍率接力，微滚保留 {kept}/{} 张在途工单",
                    pending.len()
                );
                let s = edit(cx, id);
                s.view = view.clone();
                self.root
                    .update(cx, |this, cx| this.act(Cmd::FreeAnchor, w, cx));
                let image = state(cx).cache.lru.get(&key).unwrap().clone();
                println!(
                    "6400% 首批合成 {visible} 块，含动画 {:.1} ms",
                    self.since.elapsed().as_secs_f64() * 1000.
                );
                self.transfer = Some((id, meta, view, key, image));
                shortcut(w, cx, "alt-home");
                self.stage = 29;
            }
            29 => {
                ensure!(root.nav.home && root.nav.reading().is_none() && root.nav.tabs.len() == 2);
                if root.ui.desk.value() != 1. {
                    return Ok(false);
                }
                shortcut(w, cx, "ctrl-w");
                shortcut(w, cx, "escape");
                let nav = &self.root.read(cx).nav;
                ensure!(
                    nav.reading() == Some(id)
                        && nav.tabs.len() == 2
                        && doc(cx, id).view == self.transfer.as_ref().unwrap().2,
                    "主页返回改变了标签或视口"
                );
                shortcut(w, cx, "ctrl-k");
                ensure!(
                    self.root
                        .read(cx)
                        .commands(cx)
                        .iter()
                        .any(|item| item.0 == Cmd::Desk && item.3 == "Alt+Home")
                );
                shortcut(w, cx, "escape");
                self.stage = 30;
            }
            30 => {
                // 点击真实入口，再用同一标签启动拆窗，验证高倍纹理跨书桌和拆窗都复用。
                let p = point(px(25.), px(56.));
                press(w, cx, p, MouseButton::Left, 1);
                release(w, cx, p, 1);
                ensure!(self.root.read(cx).nav.home, "主页按钮未命中");
                self.stage = 31;
            }
            31 => {
                ensure!(root.nav.home);
                println!("Alt+Home、Esc、主页按钮、命令面板与 6400% 视口保持 OK");
                let button = MouseButton::Left;
                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: point(px(300.), px(19.)),
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                let original = self.root.read(cx).nav.tabs.clone();
                for (x, slot) in [(120., 0), (300., 1)] {
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x), px(19.)),
                            pressed_button: Some(button),
                            ..Default::default()
                        }),
                        cx,
                    );
                    let root = self.root.read(cx);
                    ensure!(
                        root.nav.tabs[slot] == original[1]
                            && matches!(root.drag, Some(Drag::Tab(_, _, false))),
                        "水平重排或插入目标失效"
                    );
                }
                let position = point(px(320.), px(135.));
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(button),
                        ..Default::default()
                    }),
                    cx,
                );
                ensure!(
                    matches!(self.root.read(cx).drag, Some(Drag::Tab(_, _, true))),
                    "未出现拆窗提示"
                );
                self.stage = 3;
            }
            3 => {
                w.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: point(px(320.), px(135.)),
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                self.stage = 4;
            }
            4 => {
                if root.nav.tabs.len() != 1 || cx.windows().len() != 2 {
                    return Ok(false);
                }
                let (id, meta, v, k, img) = self.transfer.as_ref().unwrap();
                let s = doc(cx, *id);
                ensure!(
                    s.owner != self.root.entity_id()
                        && Arc::ptr_eq(meta, &s.meta)
                        && app(cx).opens == 2,
                    "重复打开或会话没有迁移"
                );
                ensure!(
                    v.zoom() == s.view.zoom()
                        && v.scroll_y == s.view.scroll_y
                        && v.scroll_x == s.view.scroll_x,
                    "拆窗改变了视口"
                );
                ensure!(
                    Arc::ptr_eq(img, state(cx).cache.lru.get(k).unwrap()),
                    "未保留共享贴图"
                );
                let before = app(cx).cache.lru.used();
                let count = app(cx).cache.drops;
                // 测试专用极小预算：驱逐实际已绘制的纹理，而非伪造 Arc 或模拟 drop。
                TextureCache::resize(1, w, cx);
                let cache = &app(cx).cache;
                ensure!(
                    cache.lru.used() <= 1 << 20 && cache.drops > count,
                    "没有释放超预算纹理"
                );
                println!(
                    "拆窗零重载；纹理 {} → {} B，drop_image {} 次，累计丢弃过期结果 {}，高清入缓存 {} 块",
                    before,
                    cache.lru.used(),
                    cache.drops - count,
                    cache.stale,
                    cache.tiles
                );
                TextureCache::resize(256, w, cx);
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Zoom(0.1), w, cx);
                    this.act(Cmd::End, w, cx);
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Drawer(1), w, cx);
                });
                self.stage = 5;
            }
            5 => {
                ensure!(
                    s.view.zoom() == 0.1 && s.current() + 1 == s.meta.pages.len(),
                    "10% 末页定位错误：z={} page={}/{} dims={:?}",
                    s.view.zoom(),
                    s.current() + 1,
                    s.meta.pages.len(),
                    s.dimensions
                );
                if s.motion.is_some() || s.thumb_range.is_empty() {
                    return Ok(false);
                }
                ensure!(
                    s.thumb_range.len() <= ((s.dimensions.1 / 247.).ceil() as usize + 4),
                    "缩略图请求不受视口限制"
                );
                let key = canvas::thumbnail(s, s.current(), false);
                if state(cx).cache.lru.get(&key).is_none() {
                    return Ok(false);
                }
                println!("10% 定位末页，缩略图请求范围 {:?}", doc(cx, id).thumb_range);
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Fit(false), w, cx);
                    this.act(Cmd::Rotate, w, cx);
                    this.act(Cmd::Invert, w, cx);
                    this.act(Cmd::Toolbar(BarPolicy::Hidden), w, cx);
                    this.act(Cmd::Hud(BarPolicy::Shown), w, cx);
                    this.act(Cmd::Clean, w, cx);
                });
                self.stage = 6;
            }
            6 => {
                ensure!(
                    root.header(cx) == 36. && root.clean && app(cx).config.hud.visible(root.clean),
                    "固定显隐未覆盖 F11"
                );
                if !s
                    .painted
                    .iter()
                    .any(|k| k.1 && k.0.rotation == Rotation::R90)
                {
                    return Ok(false);
                }
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Clean, w, cx);
                    this.act(Cmd::Hud(BarPolicy::Hidden), w, cx);
                    this.act(Cmd::Go, w, cx);
                    this.field.set("1");
                    this.edit_key("enter", false, w, cx);
                });
                self.stage = 7;
            }
            7 => {
                ensure!(
                    s.current() == 0
                        && root.header(cx) == 36.
                        && !app(cx).config.hud.visible(false),
                    "隐藏后跳页失败"
                );
                let position = point(px(210.), px(48.));
                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        position,
                        button: MouseButton::Right,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                ensure!(
                    matches!(self.root.read(cx).modal, Modal::Bars(_)),
                    "隐藏后未找到右键恢复入口"
                );
                println!("夜间滤镜、90° 旋转、工具栏策略、隐藏时跳页与右键恢复入口 OK");
                self.stage = 8;
            }
            8 => {
                // 实际点击上下文菜单第二项，不能只直接改策略来替代命中测试。
                let position = point(px(280.), px(98.));
                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                w.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                ensure!(
                    app(cx).config.hud == BarPolicy::Default,
                    "右键未恢复底栏默认策略"
                );
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                self.since = Instant::now();
                self.stage = 9;
            }
            9 => {
                if self.since.elapsed() < Duration::from_millis(2200) {
                    return Ok(false);
                }
                ensure!(root.hud_state.opacity() == 0., "底栏闲置后没有收起");
                let viewport = w.viewport_size();
                let position = point(viewport.width * 0.5, viewport.height - px(10.));
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                self.since = Instant::now();
                self.stage = 10;
            }
            10 => {
                if self.since.elapsed() < Duration::from_millis(250) {
                    return Ok(false);
                }
                ensure!(root.hud_state.opacity() == 1., "鼠标靠近下沿没有唤醒底栏");
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Hud(BarPolicy::Hidden), w, cx));
                self.stage = 11;
            }
            11 => {
                if root.hud_state.opacity() != 0. {
                    return Ok(false);
                }
                // 阶段 1 已交换滚轮含义。普通位移不能唤醒徽章，只有缩放可以。
                scroll(w, cx, true, -1.);
                self.since = Instant::now();
                self.stage = 40;
            }
            40 => {
                if self.since.elapsed() < Duration::from_millis(160) {
                    return Ok(false);
                }
                ensure!(root.hud_state.badge_opacity() == 0., "普通滚动弹出了倍率");
                scroll(w, cx, false, 1.);
                self.since = Instant::now();
                self.stage = 41;
            }
            41 => {
                if self.since.elapsed() < Duration::from_millis(180) {
                    return Ok(false);
                }
                ensure!(
                    root.hud_state.badge_opacity() == 1. && root.hud_state.opacity() == 0.,
                    "隐藏 HUD 时倍率徽章未单独显示"
                );
                // 在徽章正下方派发中键，必须穿透到抓手。
                let p = point(
                    w.viewport_size().width - px(root.rail_width() + 42.),
                    w.viewport_size().height - px(34.),
                );
                press(w, cx, p, MouseButton::Middle, 1);
                ensure!(
                    matches!(self.root.read(cx).drag, Some(Drag::Pan(_))),
                    "徽章阻挡鼠标"
                );
                w.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        position: p,
                        button: MouseButton::Middle,
                        ..Default::default()
                    }),
                    cx,
                );
                self.stage = 42;
            }
            42 => {
                if self.since.elapsed() < Duration::from_millis(1150) {
                    return Ok(false);
                }
                ensure!(root.hud_state.badge_opacity() == 0., "倍率徽章没有淡出");
                println!("右键恢复、闲置淡出、下沿自动唤醒、固定隐藏、倍率徽章穿透与淡出 OK");
                let pen = self.root.read(cx).pen;
                let clean = self.root.read(cx).clean;
                for key in ["p", "ctrl-shift-f", "f11", "ctrl-,", "ctrl-k"] {
                    w.dispatch_event(
                        PlatformInput::KeyDown(gpui::KeyDownEvent {
                            keystroke: gpui::Keystroke::parse(key).unwrap(),
                            is_held: true,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                }
                let root = self.root.read(cx);
                ensure!(
                    pen == root.pen && clean == root.clean && root.modal == Modal::None,
                    "按住开关键产生了重复切换"
                );
                for (key, expected) in [
                    ("ctrl-,", Modal::Settings),
                    ("escape", Modal::None),
                    ("ctrl-k", Modal::Palette),
                    ("escape", Modal::None),
                ] {
                    w.dispatch_event(
                        PlatformInput::KeyDown(gpui::KeyDownEvent {
                            keystroke: gpui::Keystroke::parse(key).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                    ensure!(
                        self.root.read(cx).modal == expected,
                        "快捷键 {key} 未打开预期界面"
                    );
                }
                println!("GPUI Ctrl+, / Ctrl+K / Esc 快捷键派发 OK");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Pen, w, cx);
                    this.act(Cmd::Mods, w, cx);
                    this.act(Cmd::Reload, w, cx);
                });
                self.stage = 12;
            }
            12 => {
                if app(cx).mods.loading {
                    return Ok(false);
                }
                let index = app(cx)
                    .mods
                    .themes
                    .iter()
                    .position(|t| t.id == "matcha-paper")
                    .ok_or_else(|| anyhow::anyhow!("找不到抹茶主题"))?;
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Cancel, w, cx);
                    this.act(Cmd::Theme(index), w, cx);
                });
                ensure!(app(cx).config.theme_id == "matcha-paper", "Mod 主题未切换");
                self.stage = 13;
            }
            13 => {
                if s.motion.is_some() {
                    return Ok(false);
                }
                let p = point(
                    w.viewport_size().width * 0.5,
                    w.viewport_size().height * 0.5,
                );
                let button = MouseButton::Left;
                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: p,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                for j in 1..=20 {
                    let position = p + point(px(j as f32 * 3.), px((j as f32 * 0.3).sin() * 20.));
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: Some(button),
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                ensure!(doc(cx, id).draft.is_some(), "未进入笔迹预览");
                self.stage = 14;
            }
            14 => {
                let position = point(
                    w.viewport_size().width * 0.5 + px(64.),
                    w.viewport_size().height * 0.5,
                );
                w.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        position,
                        button: MouseButton::Left,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                let path = doc(cx, id).meta.path.clone();
                ensure!(app(cx).notes.dirty(&path), "墨迹未提交");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Mark(annotations::Annotate::Undo), w, cx);
                });
                ensure!(!app(cx).notes.dirty(&path), "撤销至空白后仍显示未保存");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Mark(annotations::Annotate::Redo), w, cx)
                });
                ensure!(app(cx).notes.dirty(&path), "重做后未显示未保存");
                w.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("ctrl-s").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                self.since = Instant::now();
                self.stage = 15;
            }
            15 => {
                if app(cx).notes.dirty(&s.meta.path) {
                    return Ok(false);
                }
                ensure!(app(cx).notes.list(&s.meta).len() == 1, "墨迹撤销/重做失败");
                let saved =
                    annotation::Notebook::load(&s.meta.path.with_file_name("annotations.toml"))?;
                // PDF 与 sidecar 各有一个写者；允许本地基线在下一次合并时才落盘。
                ensure!(app(cx).notes.write_error.is_none(), "后台写入失败");
                if saved.layers.get(&s.meta.path).is_none_or(|v| v.dirty) {
                    return Ok(false);
                }
                ensure!(
                    saved.books.get(&s.meta.path).map(Vec::as_slice)
                        == Some(app(cx).notes.list(&s.meta)),
                    "本地笔迹回读不一致"
                );
                println!(
                    "墨迹预览、撤销重做、本地回读、热重载与抹茶主题 OK；Ctrl+S 临时副本原子写回 {:.1} ms",
                    self.since.elapsed().as_secs_f64() * 1000.
                );
                let (i, j, _) = app(cx)
                    .mods
                    .catalog
                    .commands(asako_plugin::Placement::Palette)
                    .find(|(_, _, c)| c.id == "count")
                    .ok_or_else(|| anyhow::anyhow!("统计命令未注册"))?;
                self.root.update(cx, |this, cx| {
                    this.toast = None;
                    this.act(Cmd::Run(i, j), w, cx);
                });
                self.stage = 16;
            }
            16 => {
                let Some(toast) = &root.toast else {
                    return Ok(false);
                };
                ensure!(
                    toast.message == "请先选中文字",
                    "Mod 返回异常：{}",
                    toast.message
                );
                println!("Rhai 命令与无选区反馈 OK");
                w.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("ctrl-f").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                ensure!(
                    self.root.read(cx).modal == Modal::Search,
                    "Ctrl+F 搜索入口失效"
                );
                self.root.update(cx, |this, cx| {
                    this.toast = None;
                    this.field.set("旧检索");
                    this.edit_key("enter", false, w, cx);
                    this.edit_key("backspace", false, w, cx);
                    assert!(!doc(cx, id).search.pending && doc(cx, id).search.query.is_empty());
                    this.field.set("戏剧");
                    this.edit_key("enter", false, w, cx);
                });
                self.stage = 17;
            }
            17 if root.modal == Modal::Search => {
                if s.search.pending {
                    return Ok(false);
                }
                ensure!(s.search.query == "戏剧", "未提交检索词");
                if let Some(hit) = s.search.hits.first() {
                    ensure!(s.current() == hit.page, "搜索首项未跳转");
                }
                // 自定义的纯扫描样本允许没有文本层；默认真书必须实际命中。
                if filename(&s.meta.path).contains("世界戏剧史") {
                    ensure!(!s.search.hits.is_empty(), "文本版未找到“戏剧”");
                }
                if s.motion.is_some() {
                    return Ok(false);
                }
                println!("Ctrl+F 检索完成，命中 {} 处", s.search.hits.len());
                // 用真实命中框生成点击坐标，覆盖旋转和异步取文字；无文本层的自选样书跳过。
                if let Some(hit) = s.search.hits.first()
                    && let Some(&r) = hit.rects.first()
                {
                    let p = canvas::relative(&s.layout, hit.page, &s.view);
                    let r = s.layout.rotation(hit.page).rect(r, s.meta.pages[hit.page]);
                    let pos = point(
                        px((p.x + (r.x + r.width * 0.5) * s.view.zoom()) as f32),
                        px(root.header(cx) + (p.y + (r.y + r.height * 0.5) * s.view.zoom()) as f32),
                    );
                    self.root.update(cx, |this, cx| {
                        this.act(Cmd::Hand(false), w, cx);
                        this.act(Cmd::SelectionBar, w, cx);
                    });
                    press(w, cx, pos, MouseButton::Left, 1);
                    release(w, cx, pos + point(px(4.), px(0.)), 1);
                    ensure!(doc(cx, id).selection.end.is_none(), "4px 微移越过死区");
                    press(w, cx, pos, MouseButton::Left, 2);
                    release(w, cx, pos, 2);
                    self.stage = 21;
                } else {
                    self.stage = 23;
                }
            }
            21 => {
                if s.selection.text.is_none() {
                    return Ok(false);
                }
                ensure!(
                    !s.selection.lines.is_empty()
                        && self.root.update(cx, |this, cx| this
                            .selection_tools(id, &doc(cx, id).displayed(), w, cx)
                            .is_none()),
                    "关闭浮条影响划词"
                );
                press(w, cx, point(px(160.), px(130.)), MouseButton::Right, 1);
                ensure!(matches!(self.root.read(cx).modal, Modal::Bars(_)));
                self.stage = 22;
            }
            22 => {
                let sel = &s.selection;
                let term = sel
                    .text
                    .as_ref()
                    .unwrap()
                    .1
                    .selection(sel.range.clone())
                    .unwrap();
                let p = point(px(223.), px(182.));
                press(w, cx, p, MouseButton::Left, 1);
                release(w, cx, p, 1);
                let root = self.root.read(cx);
                ensure!(
                    root.modal == Modal::Search
                        && root.field.value == term.trim()
                        && doc(cx, id).search.query == term.trim(),
                    "右键搜词未填入并提交：{term}"
                );
                println!("4px 微移、旋转页双击、禁用浮条与右键搜词 OK");
                self.stage = 27;
            }
            27 => {
                if s.search.pending {
                    return Ok(false);
                }
                press(w, cx, point(px(160.), px(130.)), MouseButton::Right, 1);
                self.stage = 28;
            }
            28 => {
                // 点高亮行第二个圆点。标注笔记和书籍均在本次临时目录内。
                let n = app(cx).notes.list(&s.meta).len();
                let p = point(px(348.), px(218.));
                press(w, cx, p, MouseButton::Left, 1);
                release(w, cx, p, 1);
                let s = doc(cx, id);
                let notes = app(cx).notes.list(&s.meta);
                ensure!(
                    notes.len() == n + 1
                        && s.selection.lines.is_empty()
                        && notes
                            .iter()
                            .any(|note| note.annotation.color == annotation::Color::Sage
                                && matches!(note.annotation.mark, annotation::Mark::Highlight(_))),
                    "划词右键标注失败"
                );
                println!("右键色样点击及青苔高亮落盘 OK");
                self.stage = 23;
            }
            23 => {
                if s.search.pending {
                    return Ok(false);
                }
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Deselect, w, cx);
                    this.act(Cmd::Hand(false), w, cx);
                    this.act(Cmd::Toolbar(BarPolicy::Default), w, cx);
                    this.act(Cmd::Invert, w, cx);
                    for _ in 0..3 {
                        this.act(Cmd::Rotate, w, cx);
                    }
                    this.act(Cmd::Fit(false), w, cx);
                });
                self.stage = 24;
            }
            24 => {
                if s.motion.is_some() {
                    return Ok(false);
                }
                ensure!(
                    (s.dimensions.0 + 12. - f32::from(w.viewport_size().width) as f64).abs() < 1.,
                    "常规轨未预留宽度"
                );
                let p = point(
                    w.viewport_size().width - px(6.),
                    px(root.header(cx) + s.dimensions.1 as f32 * 0.5),
                );
                press(w, cx, p, MouseButton::Left, 1);
                release(w, cx, p, 1);
                let s = doc(cx, id);
                ensure!(
                    (s.view.scroll_y
                        - (s.layout.bounds(s.view.zoom()).height - s.dimensions.1) * 0.5)
                        .abs()
                        < 1.,
                    "普通轨中点跳转错误"
                );
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Minimap, w, cx));
                self.stage = 25;
            }
            25 => {
                // 动画期间还不是最终轨宽，等插值终止再测实际画布和拖拽命中。
                if root.rail_width() != 86. {
                    return Ok(false);
                }
                ensure!(
                    (s.dimensions.0 + 86. - f32::from(w.viewport_size().width) as f64).abs() < 1.,
                    "缩略轨未预留宽度"
                );
                ensure!(
                    !s.rail_range.is_empty()
                        && s.rail_range.len() <= (s.dimensions.1 / 72.).ceil() as usize + 2
                );
                let p = point(
                    w.viewport_size().width - px(30.),
                    px(root.header(cx) + s.dimensions.1 as f32 * 0.5),
                );
                press(w, cx, p, MouseButton::Left, 1);
                ensure!(
                    matches!(self.root.read(cx).drag, Some(Drag::Rail(_))),
                    "未抓住滑框"
                );
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: p - point(px(0.), px(145.)),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                self.stage = 26;
            }
            26 => {
                let p = point(
                    w.viewport_size().width - px(30.),
                    px(root.header(cx) + s.dimensions.1 as f32 * 0.5 - 145.),
                );
                let mid = (s.layout.bounds(s.view.zoom()).height - s.dimensions.1) * 0.5;
                ensure!(s.motion.is_none() && s.view.scroll_y < mid, "拖动未直达");
                let keys = s
                    .rail_range
                    .clone()
                    .map(|i| canvas::thumbnail(s, i, false))
                    .collect::<Vec<_>>();
                if keys
                    .iter()
                    .any(|key| state(cx).cache.lru.get(key).is_none())
                {
                    return Ok(false);
                }
                release(w, cx, p, 1);
                println!(
                    "常规轨直达、Minimap 拖动及视口扣宽 OK，可见微缩页 {} 张",
                    keys.len()
                );
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Drawer(2), w, cx);
                    this.act(Cmd::Hud(BarPolicy::Shown), w, cx);
                });
                self.stage = 32;
            }
            32 => {
                if root.sidebar_width() != 268. {
                    return Ok(false);
                }
                ensure!(
                    (s.dimensions.0 + 268. + 86. - f32::from(w.viewport_size().width) as f64).abs()
                        < 1.,
                    "侧栏和 Minimap 的实际占宽不正确"
                );
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Settings, w, cx));
                self.stage = 33;
            }
            33 => {
                if root.ui.sheets.settings.alpha.value() != 1. {
                    return Ok(false);
                }
                ensure!(
                    root.modal == Modal::Settings && root.settings_page == SettingsPage::Reading
                );
                w.resize(size(px(660.), px(470.)));
                self.stage = 55;
            }
            // 两轮实际 prepaint；分别比较外框与关闭热区，不用公式推算位置。
            55..=62 => {
                let small = self.stage <= 58;
                let target = if small {
                    size(px(660.), px(470.))
                } else {
                    size(px(1160.), px(850.))
                };
                if w.viewport_size() != target {
                    return Ok(false);
                }
                let actual = [root.probes[SETTINGS].get(), root.probes[CLOSE].get()];
                let slot = (self.stage - 55) % 4;
                ensure!(
                    actual[0].size == overlays::settings_size(target)
                        && actual[1].size.width > px(0.),
                    "布局测量异常：{actual:?}"
                );
                if slot == 0 {
                    self.geometry = actual;
                    if small {
                        let handle = &root.settings_scroll[0];
                        ensure!(handle.max_offset().y > px(0.), "正文没有可用滚动范围");
                        handle.set_offset(point(px(0.), px(-45.)));
                    }
                } else {
                    ensure!(
                        actual == self.geometry,
                        "切页偏移：{actual:?} != {:?}",
                        self.geometry
                    );
                    ensure!(
                        root.settings_scroll[1].offset().y == px(0.)
                            && root.settings_scroll[2].offset().y == px(0.),
                        "页签串用滚动位置"
                    );
                }
                if slot == 3 {
                    if small {
                        ensure!(
                            root.settings_scroll[0].offset().y == px(-45.),
                            "页签滚动位置丢失"
                        );
                    }
                    println!("视口 {target:?} 设置/关闭热区 {actual:?}，三页签偏差 0px");
                    root.settings_scroll[0].set_offset(point(px(0.), px(0.)));
                    if small {
                        w.resize(size(px(1160.), px(850.)));
                    } else {
                        shortcut(w, cx, "ctrl-k");
                        ensure!(self.root.read(cx).typing());
                        self.root.update(cx, |this, cx| {
                            gpui::EntityInputHandler::replace_text_in_range(
                                this, None, "open", w, cx,
                            )
                        });
                        ensure!(self.root.read(cx).field.value == "open");
                    }
                } else {
                    let cmd = [Cmd::System, Cmd::Mods, Cmd::Reading][slot];
                    self.root.update(cx, |this, cx| this.act(cmd, w, cx));
                }
                self.stage += 1;
            }
            63..=66 => {
                if root.ui.sheets.palette.alpha.value() != 1. {
                    return Ok(false);
                }
                ensure!(root.ui.sheets.shade.value() == 1., "切换遮罩闪烁");
                let y = root.probes[PALETTE].get().origin.y;
                if self.stage == 63 {
                    self.palette_top = y;
                    ensure!((y - overlays::palette_top(w.viewport_size().height)).abs() < px(1.));
                } else {
                    ensure!(self.palette_top == y, "命令面板上沿偏移");
                }
                match self.stage {
                    63 => self.root.update(cx, |this, _| this.field.set("实际大小")),
                    64 => {
                        ensure!(root.commands(cx).len() == 1);
                        self.root.update(cx, |this, _| this.field.set(""))
                    }
                    65 => {
                        ensure!(root.commands(cx).len() >= 7);
                        self.root
                            .update(cx, |this, _| this.field.set("无匹配项-00000"))
                    }
                    _ => {
                        ensure!(root.commands(cx).is_empty());
                        shortcut(w, cx, "ctrl-,");
                    }
                }
                self.stage += 1;
            }
            67 => {
                let alpha = root.ui.sheets.settings.alpha.value();
                if alpha <= 0.1 {
                    return Ok(false);
                }
                shortcut(w, cx, "escape");
                ensure!(self.root.read(cx).modal == Modal::None && !self.root.read(cx).typing());
                self.stage = 68;
            }
            68 => {
                ensure!(root.ui.sheets.settings.alpha.value() > 0., "缺少设置退场层");
                let y = s.view.scroll_y;
                let position = w.viewport_size().center();
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(0.), px(-7.))),
                        modifiers: Modifiers {
                            control: app(cx).config.swap_wheel_zoom,
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    cx,
                );
                ensure!(doc(cx, id).view.scroll_y > y, "纯绘制层拦截了正文滚轮");
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Hand(true), w, cx));
                press(w, cx, position, MouseButton::Left, 1);
                ensure!(
                    matches!(self.root.read(cx).drag, Some(Drag::Pan(_))),
                    "纯绘制层拦截了正文点击"
                );
                release(w, cx, position, 1);
                shortcut(w, cx, "ctrl-,");
                self.stage = 69;
            }
            69 => {
                ensure!(
                    root.ui.sheets.settings.alpha.value() > 0. && root.modal == Modal::Settings,
                    "反向重开闪回零"
                );
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::ReduceMotion), w, cx)
                });
                self.stage = 70;
            }
            70 => {
                ensure!(
                    root.ui.sheets.settings.alpha.value() == 1.
                        && root.ui.sheets.settings.y.value() == 0.
                );
                let pos = root.probes[CLOSE].get().center();
                press(w, cx, pos, MouseButton::Left, 1);
                release(w, cx, pos, 1);
                ensure!(self.root.read(cx).modal == Modal::None, "关闭按钮失效");
                self.stage = 71;
            }
            71 => {
                ensure!(
                    root.ui.sheets.settings.alpha.value() == 0.
                        && root.ui.sheets.shade.value() == 0.
                );
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::ReduceMotion), w, cx);
                    this.act(Cmd::Cancel, w, cx);
                    this.act(Cmd::Hand(false), w, cx);
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Minimap, w, cx);
                    this.act(Cmd::Hud(BarPolicy::Hidden), w, cx);
                });
                let position = point(px(400.), px(300.));
                let paths =
                    gpui::ExternalPaths(["a.pdf".into(), "b.PDF".into()].into_iter().collect());
                w.dispatch_event(
                    PlatformInput::FileDrop(gpui::FileDropEvent::Entered { position, paths }),
                    cx,
                );
                ensure!(self.root.read(cx).pdf_drag == 2, "外部拖入数量错误");
                w.dispatch_event(PlatformInput::FileDrop(gpui::FileDropEvent::Exited), cx);
                self.stage = 34;
            }
            34 => {
                ensure!(root.pdf_drag == 0, "外部拖拽未清理");
                if root.sidebar_width() != 0. || root.rail_width() != 12. {
                    return Ok(false);
                }
                println!("侧栏与 Minimap 双向伸缩、设置入场终态 OK");
                println!(
                    "命令面板上沿 {:?}，切页、退场滚轮/点击穿透、打断重开、减弱动效、外部拖拽 OK",
                    self.palette_top
                );
                self.root.update(cx, |this, cx| {
                    // 后续原有精确续读回归继续验证 90°，不能用零旋转代替。
                    this.act(Cmd::Rotate, w, cx);
                    this.field.set("");
                    this.act(Cmd::System, w, cx);
                });
                self.stage = 17;
            }
            17 => {
                ensure!(
                    root.modal == Modal::Settings && root.settings_page == SettingsPage::System
                );
                ensure!(
                    root.commands(cx)
                        .iter()
                        .any(|item| item.0 == Cmd::OpenSeparate)
                );
                let path = s.meta.path.clone();
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::Recent), w, cx);
                    this.act(Cmd::Cancel, w, cx);
                    this.act(Cmd::Zoom(3.125), w, cx);
                    this.act(Cmd::Jump(3), w, cx);
                    let s = edit(cx, id);
                    s.view.scroll_x += 41.125;
                    s.view.scroll_y += 201.875;
                    s.constrain();
                    state(cx).remember(id);
                    this.open_files(vec![path], false, w, cx);
                });
                let s = doc(cx, id);
                self.bookmark = Some(Bookmark::capture(
                    &s.meta.path,
                    s.current(),
                    &s.layout,
                    &s.view,
                ));
                self.stage = 18;
            }
            18 => {
                let actual = Bookmark::capture(&s.meta.path, s.current(), &s.layout, &s.view);
                ensure!(
                    root.nav.tabs.len() == 2
                        && !app(cx).config.show_recent_on_home
                        && Some(&actual) == self.bookmark.as_ref(),
                    "重开未恢复精确位置：{actual:?}"
                );
                let path = s.meta.path.clone();
                let other = self.transfer.as_ref().unwrap().1.path.clone();
                let missing = path.with_file_name("missing.pdf");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::Position), w, cx);
                    this.act(Cmd::Prefer(Preference::OpenWindow(true)), w, cx);
                    state(cx)
                        .config
                        .store_session(vec![missing, path, other], 1);
                    let session = app(cx).config.startup(vec![]);
                    this.load_tabs(session.files, Some(session.active), w, cx);
                });
                self.stage = 19;
            }
            19 => {
                ensure!(
                    root.nav.tabs.len() == 4
                        && root.nav.tabs[2] == id
                        && s.current() == 0
                        && s.layout.rotation(0) == Rotation::R0,
                    "关闭位置恢复、失效路径跳过或活动项定位失败"
                );
                let tabs = root.nav.tabs.clone();
                let path = s.meta.path.clone();
                state(cx).snapshot(&tabs, Some(id));
                let session = &app(cx).config.last_session;
                ensure!(
                    session.active == 2
                        && session.files.len() == 4
                        && session.files[3] == self.transfer.as_ref().unwrap().1.path
                );
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::KeepFiles), w, cx);
                    this.open_files(vec![path], false, w, cx);
                });
                self.stage = 20;
            }
            _ => {
                if cx.windows().len() != 3 || app(cx).sessions.len() != 6 {
                    return Ok(false);
                }
                ensure!(
                    root.nav.tabs.len() == 4
                        && app(cx).config.last_session.files.is_empty()
                        && app(cx).opens == 2
                );
                // 开启关窗驻留后，Ctrl+Q 仍应走真实退出路径。此时第三扇窗口活动，
                // 退出快照应合并 4 + 1 + 1 个标签，不能被各窗口依次释放覆盖。
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::KeepFiles), w, cx);
                    this.act(Cmd::Prefer(Preference::Close), w, cx);
                    this.act(Cmd::Cancel, w, cx);
                });
                println!(
                    "Ctrl+F、启动与系统、标签/独立窗分流、旋转与行内偏移续读、会话顺序与无效路径跳过 OK"
                );
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// run 返回后读取临时目录内的真实 settings.toml，覆盖后台写线程的最终刷盘。
pub fn verify_exit(path: &Path) -> anyhow::Result<()> {
    let config = AppConfig::load(path)?;
    let notes = annotation::Notebook::load(&path.with_file_name("annotations.toml"))?;
    anyhow::ensure!(
        notes
            .books
            .values()
            .flatten()
            .any(|m| matches!(m.annotation.mark, annotation::Mark::Ink { .. })),
        "退出后缺少本地笔迹"
    );
    let session = config.startup(vec![]);
    anyhow::ensure!(
        config.close_to_tray && session.files.len() == 6 && session.active == 5,
        "退出快照错误：{session:?}"
    );
    let first = &session.files[0];
    let second = &session.files[3];
    anyhow::ensure!(
        first != second
            && session
                .files
                .iter()
                .eq([first, first, first, second, second, first]),
        "退出标签顺序不符"
    );
    println!("Ctrl+Q 三窗退出，6 个标签、顺序与活动项已从隔离 settings.toml 回读");
    Ok(())
}
