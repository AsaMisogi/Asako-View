//! 用真实 HWND、PDF、GPUI 命中测试和鼠标捕获验证主链路。只读样书，不读写用户设置。
use super::*;
use gpui::{
    Entity, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    ScrollEvent,
};
use std::{cell::Cell, rc::Rc};
struct Check {
    root: Entity<WorkspaceWindow>,
    ok: Rc<Cell<bool>>,
    start: Instant,
    stage: usize,
    events: usize,
    since: Instant,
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
        transfer: None,
    };
    w.on_next_frame(move |w, cx| check.step(w, cx));
}
fn scroll(w: &mut Window, cx: &mut App, control: bool, lines: f32) {
    let p = w.viewport_size();
    w.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: point(p.width / 2. + px(43.), px(74.) + (p.height - px(74.)) / 2.),
            delta: ScrollDelta::Lines(point(0., lines)),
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
    fn step(mut self, w: &mut Window, cx: &mut App) {
        match self.check(w, cx) {
            Ok(false) if self.start.elapsed() < Duration::from_secs(25) => {
                w.on_next_frame(move |w, cx| self.step(w, cx));
                w.refresh();
            }
            Ok(true) => {
                self.ok.set(true);
                cx.quit();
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
    }
    fn check(&mut self, w: &mut Window, cx: &mut App) -> anyhow::Result<bool> {
        use anyhow::ensure;
        let root = self.root.read(cx);
        if root.loading > 0 {
            return Ok(false);
        }
        ensure!(root.message.is_none(), "打开失败：{:?}", root.message);
        let id = root.active.ok_or_else(|| anyhow::anyhow!("无活动标签"))?;
        let s = doc(cx, id);
        ensure!(s.error.is_none(), "{:?}", s.error);
        match self.stage {
            0 => {
                ensure!(root.tabs.len() == 2, "请提供两本 PDF");
                if s.last_frame.is_empty() {
                    return Ok(false);
                }
                println!(
                    "{} 页，启动至可见 Base 帧 {:.1} ms",
                    s.meta.pages.len(),
                    self.start.elapsed().as_secs_f64() * 1000.
                );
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
                    self.root.update(cx, |this, cx| this.act(Cmd::Swap, w, cx));
                    let v = doc(cx, id).view.clone();
                    scroll(w, cx, true, -1.);
                    let s = doc(cx, id);
                    ensure!(
                        s.view.zoom() == v.zoom() && s.view.scroll_y > v.scroll_y,
                        "反转滚动失败"
                    );
                    let (x, y, _) = s.dimensions;
                    let anchor = |v: &ViewportState| {
                        (
                            (v.scroll_x + x / 2. + 43.) / v.zoom(),
                            (v.scroll_y + y / 2.) / v.zoom(),
                        )
                    };
                    let old = anchor(&s.view);
                    scroll(w, cx, false, 150.);
                    let v = &doc(cx, id).view;
                    let new = anchor(v);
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
                    .last_frame
                    .iter()
                    .filter(|(k, _)| matches!(k.0.layer, Layer::Detail(_)))
                    .count();
                if s.motion.is_some() || visible == 0 {
                    return Ok(false);
                }
                let key = s
                    .last_frame
                    .iter()
                    .find(|(k, _)| matches!(k.0.layer, Layer::Detail(_)))
                    .unwrap()
                    .0;
                let (meta, view) = (s.meta.clone(), s.view.clone());
                let image = state(cx).cache.lru.get(&key).unwrap().clone();
                println!(
                    "6400% 首批合成 {visible} 块，含动画 {:.1} ms",
                    self.since.elapsed().as_secs_f64() * 1000.
                );
                self.transfer = Some((id, meta, view, key, image));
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
                if root.tabs.len() != 1 || cx.windows().len() != 2 {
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
                if s.thumb_range.is_empty() {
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
                    .last_frame
                    .iter()
                    .any(|(k, _)| k.1 && k.0.rotation == Rotation::R90)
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
                let position = point(px(210.), px(240.));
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
                let position = point(px(280.), px(298.));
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
            _ => {
                if root.hud_state.opacity() != 0. {
                    return Ok(false);
                }
                println!("右键恢复、闲置淡出、下沿自动唤醒、固定隐藏优先 OK");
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
                return Ok(true);
            }
        }
        Ok(false)
    }
}
