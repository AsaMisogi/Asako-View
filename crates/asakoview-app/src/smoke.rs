//! 隐藏 HWND，内部派发 GPUI 事件。只操作入口准备的临时书籍，不修改用户配置或系统剪贴板。
use super::*;
pub(crate) use crate::test_input::{click, draw, hover, press, release, shortcut};
pub(crate) mod launch;
use gpui::{
    Entity, Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    ScrollEvent,
};
use std::{cell::Cell, rc::Rc};
// 既有 GUI 场景专测离散滚轮、候场菜单和整卷往返；外层再施加真实连续滚轮输入，
// 不改动原有轨迹或其通过条件。统计在主画布实际绘制时记录，不按后台回调冒充上屏。
#[path = "smoke/strip.rs"]
mod strip_scenario;
// 后台标签纹理保留场景与图片拖条共用同一套隐藏窗口驱动，只随 smoke 编译。
#[path = "smoke/parked.rs"]
mod parked_scenario;

#[derive(Default)]
struct DragQuality {
    targets: usize,
    mid: usize,
    formal: usize,
    partial: usize,
    mid_hits: usize,
    formal_hits: usize,
}

#[derive(Default)]
pub(crate) struct StripStats {
    drags: [DragQuality; 2],
    target: Option<usize>,
    mode: usize,
    micro_main_commits: usize,
    mid_main_commits: usize,
    smallest_mid: Option<(u32, u32)>,
    pub ahead: bool,
}

impl StripStats {
    pub fn target(&mut self, index: usize, moved: bool, down: bool, double: bool) {
        if !down {
            self.target = None;
        } else if moved {
            self.mode = usize::from(double);
            self.target = Some(index);
            self.drags[self.mode].targets += 1;
        }
    }

    pub fn hit(&mut self, mid: bool, formal: bool) {
        if self.target.is_some() {
            let d = &mut self.drags[self.mode];
            d.mid_hits += usize::from(mid);
            d.formal_hits += usize::from(formal);
        }
    }

    pub fn record(&mut self, quality: asakoview_image::PreviewQuality, size: (u32, u32)) {
        use asakoview_image::PreviewQuality;
        match quality {
            PreviewQuality::Micro => self.micro_main_commits += 1,
            PreviewQuality::Mid => {
                self.mid_main_commits += 1;
                if self
                    .smallest_mid
                    .is_none_or(|(w, h)| w * h > size.0 * size.1)
                {
                    self.smallest_mid = Some(size);
                }
            }
        }
    }

    pub fn commit(&mut self, index: usize, mid: bool, formal: bool) {
        // 每次移动只看第一幅目标画面，重复绘制或随后升档都不抬高命中率。
        if self.target == Some(index) {
            self.target = None;
            let d = &mut self.drags[self.mode];
            if mid {
                d.mid += 1;
            } else if formal {
                d.formal += 1;
            } else {
                d.partial += 1;
            }
        }
    }

    fn report(&self) {
        for (name, d) in ["单页", "双页"].into_iter().zip(&self.drags) {
            println!(
                "{name}快拖 {} 次，目标首帧 Mid={} Formal={} 正式预览待补块={} 保持上一屏={}；缓存命中 Mid={} Formal={}",
                d.targets,
                d.mid,
                d.formal,
                d.partial,
                d.targets - d.mid - d.formal - d.partial,
                d.mid_hits,
                d.formal_hits
            );
        }
        println!(
            "micro_main_commits={} mid_main_commits={} 最小 Mid={:?} 第二目标并行准备={}",
            self.micro_main_commits, self.mid_main_commits, self.smallest_mid, self.ahead
        );
        assert_eq!(self.micro_main_commits, 0, "主画布出现微图");
    }
}

pub(crate) mod strip {
    pub(crate) use super::strip_scenario::Metrics;
    use super::*;
    use anyhow::ensure;

    pub(crate) fn run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
        let root = cx.entity();
        let handle = w.window_handle();
        let stats = Rc::new(std::cell::RefCell::new(StripStats::default()));
        let report = stats.clone();
        let completed = ok.clone();
        App::on_app_quit(cx, move |_| {
            let measured = report.borrow();
            measured.report();
            if completed.get() {
                assert!(measured.ahead, "离散两格未提前准备第二目标");
                assert!(
                    measured.drags.iter().all(|d| d.targets > 0),
                    "缺少快拖实测样本"
                );
            }
            std::future::ready(())
        })
        .detach();
        let start = Instant::now();
        cx.spawn(async move |_, cx| {
            let mut since = None;
            let mut first_frame = None;
            let mut readable = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(2)).await;
                let result = handle.update(cx, |_, w, cx| -> anyhow::Result<bool> {
                    ensure!(start.elapsed().as_secs() < 30, "快滚测试超时");
                    draw(w, cx);
                    let Some(id) = root.read(cx).nav.reading() else { return Ok(false) };
                    let p = tab(cx, id).picture().unwrap();
                    let n = p.files.len();
                    if let Some(at) = since {
                        ensure!(p.index == 4, "扫页松手后仍有拖尾");
                        if !p.strip_frame().0 { return Ok(false) }
                        let history = &p.strip_test.as_ref().unwrap().history;
                        ensure!(history.ends_with(&[0, 4]), "快滚中间页被补播：{history:?}");
                        let latency = first_frame.get_or_insert_with(Instant::now).duration_since(at);
                        if !p.smoke_readable() || readable.get_or_insert_with(Instant::now).elapsed() < Duration::from_millis(130) {
                            return Ok(false);
                        }
                        println!("连续滚轮净目标第 5 页，提交 {history:?}，末次输入到首个目标画面 {:.2} ms",
                            latency.as_secs_f64() * 1000.);
                        // 同一事件里拖出再折回，期间后台无法提交任何新图；必须直接命中正式纹理。
                        let old = p.smoke_draws();
                        let g = root.read(cx).tracks.geometry(0).unwrap();
                        let pos = |i| point(g.track.left() + g.track.size.width * (i as f32 / (n - 1) as f32), g.track.center().y);
                        press(w, cx, pos(4), MouseButton::Left, 1);
                        drag_tab(w, cx, pos(7));
                        draw(w, cx);
                        drag_tab(w, cx, pos(4));
                        draw(w, cx);
                        let back = tab(cx, id).picture().unwrap();
                        ensure!(back.smoke_readable() && back.smoke_draws() == old, "折返未复用正式图");
                        ensure!(stats.borrow().drags[0].formal_hits == 1 && stats.borrow().drags[0].formal == 1,
                            "折返未命中 Formal");
                        println!("已读页快速折返：当帧命中 Formal，复用 {} 个原纹理", old.len());
                        release(w, cx, pos(4), 1);
                        // 该短程折返单列，整卷往返仍从冷工作集开始计数。
                        stats.borrow_mut().drags = Default::default();
                        root.update(cx, |v, cx| {
                            v.act(Cmd::Jump(0), w, cx);
                            v.act(Cmd::PictureReload, w, cx);
                            tab_mut(cx, id).picture_mut().unwrap().strip_test = Some(Box::default());
                            strip_scenario::run(w, cx, ok.clone());
                        });
                        return Ok(true);
                    }
                    if n < 8 || !p.smoke_readable() { return Ok(false) }
                    if p.index != 0 {
                        root.update(cx, |v, cx| v.act(Cmd::Jump(0), w, cx));
                        return Ok(false);
                    }
                    tab_mut(cx, id).picture_mut().unwrap().strip_stats = Some(stats.clone());
                    // 同一帧连发两次 +1、折返、大步幅跨尾和逆向纠偏。逐脉冲检查光标，
                    // 最后再查真实绘制历史，不能只检查逻辑下标。
                    let sent = Instant::now();
                    for (step, expected) in [(1,1), (1,2), (-1,1), (n as isize + 5,6), (-2,4)] {
                        scroll(w, cx, true, -(step as f32));
                        ensure!(tab(cx,id).picture().unwrap().index == expected, "快滚目标错误：{expected}");
                    }
                    println!("连续滚轮 5 脉冲，逻辑落点 1→2→1→6→4，输入处理 {:.2} ms", sent.elapsed().as_secs_f64()*1000.);
                    since = Some(Instant::now());
                    Ok(false)
                });
                match result {
                    Ok(Ok(false)) => continue,
                    Ok(Ok(true)) => break,
                    Ok(Err(e)) | Err(e) => {
                        eprintln!("连续滚轮冒烟失败：{e:#}");
                        cx.update(|cx| cx.quit());
                        break;
                    }
                }
            }
        }).detach();
    }
}

pub const SETTINGS: usize = 0;
pub const CLOSE: usize = 1;
pub const PALETTE: usize = 2;
pub const COLLAPSE: usize = 3;
pub const FIT_WIDTH: usize = 4;
pub const ACTUAL: usize = 5;
pub const DOUBLE: usize = 6;
pub const RTL: usize = 7;
pub const PAGED: usize = 8;
pub const SEPIA: usize = 9;
pub const BARS: usize = 10;
pub const ADD_TAB: usize = 11;
pub const MARGIN: usize = 12;
pub const UTF16: usize = 13;
pub const CRLF: usize = 14;
pub const ACTIVE_DOT: usize = 15;
pub const INACTIVE_DOT: usize = 16;
pub const GHOST_DOT: usize = 17;
pub const DOCK_LINE: usize = 18;
pub const MERGE_TAB: usize = 19;
pub const MENU_HUD: usize = 20;
pub const MENU_FIND: usize = 21;
pub const MENU_SAGE: usize = 22;
pub const FIRST_RECENT: usize = 23;
pub const REMOVE_RECENT: usize = 24;
pub const TREE_ROOT: usize = 25;
pub const TREE_UP: usize = 26;
pub const TREE_LOCATE: usize = 27;
pub const BATCH_RETRY: usize = 28;
pub const SPEAKER: usize = 29;
pub const NOTES: usize = 30;
pub const SYSTEM_THEME: usize = 31;
pub const EXTERNAL_EDITOR: usize = 32;
pub const LAUNCH: usize = 33;
pub const FOLD: usize = 34;
pub const HUD_COUNTER: usize = 35;
pub const DESK: usize = 38;
pub const MODS: usize = 39;

pub const MENU_REVEAL: usize = 37;
pub const MORE: usize = 40;

pub const MENU_PANEL: usize = 42;
pub const BENCH_VISIBLE: usize = 43;
pub const TAB_DRAG: usize = 44;
pub const TAB_AXIS: usize = 45;
pub const THEME_PATH: usize = 46;
pub const VIEW_PATH: usize = 47;
pub const NEW_GROUP: usize = 48;
pub const MD_ZOOM: usize = 49;
pub const BATCH_OUTPUT: usize = 50;
pub const BATCH_FOLDER: usize = 51;
pub const BRIGHTNESS: usize = 52;
pub const TOOLBAR_COUNTER: usize = 53;
pub const EXPAND_HUD: usize = 54;
pub type Probes = Rc<[Cell<Bounds<Pixels>>; 55]>;
fn check_title(view: &WorkspaceWindow, w: &Window) -> anyhow::Result<()> {
    let home = view.probes[DESK].get();
    let mods = view.probes[MODS].get();
    anyhow::ensure!(
        home.size.width >= px(24.)
            && home.bottom() <= px(36.)
            && mods.size.width >= px(24.)
            && mods.bottom() <= px(36.)
            && mods.left() > home.right()
            && mods.right() < w.viewport_size().width - px(138.),
        "工作台入口越界：{home:?} {mods:?}"
    );
    Ok(())
}
fn check_popup(
    view: &WorkspaceWindow,
    path: &Path,
    w: &Window,
    _cx: &Context<WorkspaceWindow>,
) -> anyhow::Result<()> {
    let bounds = view.probes[MENU_PANEL].get();
    let item = view.probes[MENU_REVEAL].get();
    anyhow::ensure!(
        view.popup.path() == Some(path)
            && view.popup_valid()
            && bounds.contains(&item.center())
            && item.size.height >= px(24.)
            && bounds.top() >= px(0.)
            && bounds.bottom() <= w.viewport_size().height
            && bounds.right() <= w.viewport_size().width,
        "菜单路径、长度或定位行异常：{:?}，预期 {path:?}，{item:?} / {bounds:?}",
        view.popup.path()
    );
    Ok(())
}
impl WorkspaceWindow {
    /// 记录最终排版结果，不用布局公式自身来证明布局正确。
    pub fn probe(&self, index: usize) -> impl IntoElement + use<> {
        // 绝对定位的原点是父级边框内缘，探针向外扩回 1px，记录完整外框。
        self.probe_exact(index).inset(px(-1.))
    }
    pub fn probe_exact(&self, index: usize) -> impl IntoElement + Styled + use<> {
        let probes = self.probes.clone();
        gpui::canvas(
            move |bounds, _, _| probes[index].set(bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}
struct Check {
    root: Entity<WorkspaceWindow>,
    ok: Rc<Cell<bool>>,
    start: Instant,
    stage: usize,
    scroll_frames: Vec<f64>,
    last_y: f64,
    since: Instant,
    geometry: [Bounds<Pixels>; 2],
    palette_top: Pixels,
    ink_origin: Point<Pixels>,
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
        scroll_frames: vec![],
        last_y: 0.,
        since: now,
        geometry: Default::default(),
        palette_top: px(0.),
        ink_origin: Point::default(),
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
            if check.stage == 120 {
                // 先释放主窗的 GPUI 借用，再从另一窗派发捕获事件。
                if let Err(e) = cx.update(|cx| dock_back(handle, cx)) {
                    eprintln!("PDF 拖回失败：{e:#}");
                    cx.update(|cx| cx.quit());
                    break;
                }
                check.stage = 121;
            }
            let result = handle.update(cx, |_, w, cx| {
                let started = Instant::now();
                w.refresh();
                w.draw(cx).clear(cx);
                if check.stage == 1 {
                    check
                        .scroll_frames
                        .push(started.elapsed().as_secs_f64() * 1000.);
                }
                check.step(w, cx)
            });
            if !matches!(result, Ok(false)) {
                break;
            }
        }
    })
    .detach();
}
// 向本进程的隐藏 HWND 投递真实 Win32 消息，不移动系统指针、不激活窗口。
// 不能用内部 GPUI MouseMove 代替：那样跳过了非客户区转发和 Windows 鼠标捕获。
#[cfg(windows)]
#[derive(Default)]
struct NativeDrag {
    last_zoom: f64,
    normal: (i32, i32, i32, i32),
    bare: (i32, i32, i32, i32),
}
#[cfg(windows)]
impl NativeDrag {
    fn rect(w: &Window) -> anyhow::Result<(i32, i32, i32, i32)> {
        use windows_sys::Win32::{
            Foundation::{POINT, RECT},
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::*,
        };
        let h = frame::hwnd(w).unwrap();
        let mut p = POINT::default();
        let mut b = RECT::default();
        unsafe {
            anyhow::ensure!(GetClientRect(h, &mut b) != 0, "无法取得客户区");
            anyhow::ensure!(ClientToScreen(h, &mut p) != 0, "无法转换客户区坐标");
            anyhow::ensure!(IsWindowVisible(h) == 0, "冒烟窗口不应变为可见");
        }
        Ok((p.x, p.y, b.right, b.bottom))
    }
    fn start(&mut self, w: &Window) -> anyhow::Result<()> {
        self.normal = Self::rect(w)?;
        Ok(())
    }
    fn check(
        &mut self,
        stage: &mut i32,
        w: &mut Window,
        cx: &mut App,
        ratio: f64,
        reader: chrome_layout::Rect,
    ) -> anyhow::Result<()> {
        use anyhow::ensure;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let h = frame::hwnd(w).unwrap();
        let post = |msg, wp, x: i32, y: i32| -> anyhow::Result<()> {
            let pos = (x as u16 as isize) | ((y as u16 as isize) << 16);
            ensure!(unsafe { PostMessageW(h, msg, wp, pos) } != 0);
            Ok(())
        };
        let b = Self::rect(w)?;
        match *stage {
            50 => {
                self.bare = b;
                ensure!(
                    (b.2 as f64 - b.3 as f64 * ratio).abs() <= ratio.max(1.),
                    "贴图比例错误 {b:?} {ratio}"
                );
                let (x, y) = (b.2 / 2, b.3 / 2);
                post(WM_LBUTTONDOWN, 1, x, y)?;
                post(WM_MOUSEMOVE, 1, x + 34, y + 21)?;
                post(WM_LBUTTONUP, 0, x, y)?;
            }
            51 => {
                let (x, y, width, height) = self.bare;
                ensure!(
                    b == (x + 34, y + 21, width, height),
                    "原生拖动未移动窗口或改变了尺寸：{:?} → {b:?}",
                    self.bare
                );
                post(
                    WM_MOUSEWHEEL,
                    (-120i16 as u16 as usize) << 16,
                    b.0 + width / 2,
                    b.1 + height / 2,
                )?;
            }
            52 => {
                ensure!(
                    b.2 < self.bare.2
                        && b.3 < self.bare.3
                        && (b.2 as f64 - b.3 as f64 * ratio).abs() <= ratio.max(1.),
                    "滚轮未等比缩放 {b:?}"
                );
                self.bare = b;
                shortcut(w, cx, "escape");
                draw(w, cx);
            }
            53 => {
                let dpi = w.scale_factor();
                let (x, y, width, height) = self.bare;
                let px = |n: f32| (n * dpi).round() as i32;
                // 大小和位置均按画布验证，不能只看窗口变大；触边夹紧允许整体平移。
                let can_fit = b.2 >= width + px(reader.x) && b.3 >= height + px(reader.y);
                ensure!(
                    b.2 >= width && b.3 > height && reader.y > 0.,
                    "退出未向外展开 {b:?}"
                );
                if can_fit {
                    ensure!(
                        (px(reader.w) - width).abs() <= 1 && (px(reader.h) - height).abs() <= 1,
                        "原画布被工作台侵占：{:?} → {reader:?}",
                        self.bare
                    );
                }
                let actual = (b.0 + px(reader.x), b.1 + px(reader.y));
                if let Some(expected) = frame::unclipped_origin(w, (x, y), actual) {
                    ensure!(actual == expected, "画布锚点移动 {expected:?} → {actual:?}");
                }
                println!(
                    "原生客户区 {:?} → {:?}，拖动、等比缩放与 Esc 贴边外扩通过",
                    self.normal, b
                );
                *stage = 1;
                return Ok(());
            }
            _ => unreachable!(),
        }
        *stage += 1;
        Ok(())
    }
}
/// 在同一张已解码图片上切换真实偏好，读取最后提交的画布和图像边界。
/// 适页只要求受限的一轴贴边；另一轴保留原始比例的自然余量。
fn check_picture_edges(
    root: &Entity<WorkspaceWindow>,
    id: TabId,
    w: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    use anyhow::ensure;
    let sample = |cx: &App| tab(cx, id).picture().unwrap().smoke_bounds().unwrap();
    let motion = app(cx).config.reduce_motion;
    state(cx).config.reduce_motion = true;
    for collapsed in [false, true] {
        state(cx).config.bars_collapsed = collapsed;
        for width in [false, true] {
            root.update(cx, |v, cx| v.act(Cmd::Fit(width), w, cx));
            for margin in [false, true, false] {
                if app(cx).config.pictures.fit_margin != margin {
                    Preference::FitMargin.apply(state(cx), None)?;
                }
                draw(w, cx);
                let (area, image, _) = sample(cx);
                let x = f32::from(area.size.width - image.size.width) * 0.5;
                let y = f32::from(area.size.height - image.size.height) * 0.5;
                let gap = if width { x } else { x.min(y) };
                let expected = if margin { 8. } else { 0. };
                ensure!(
                    (gap - expected).abs() < 0.05
                        && (f32::from(image.left() - area.left()) - x).abs() < 0.05,
                    "适应边距不对：{area:?} {image:?} margin={margin} width={width}"
                );
                if !width {
                    ensure!((f32::from(image.top() - area.top()) - y).abs() < 0.05);
                }
                let ratio = f32::from(image.size.width) / f32::from(image.size.height);
                ensure!(
                    (ratio as f64 - tab(cx, id).picture().unwrap().aspect().unwrap()).abs()
                        < 0.0001
                );
            }
        }
        println!(
            "工具栏收起={collapsed}：实绘画布 {:?}，适页/适宽边距 0→8→0，比例通过",
            sample(cx).0
        );
    }
    state(cx).config.bars_collapsed = false;
    root.update(cx, |v, cx| v.act(Cmd::Fit(false), w, cx));
    draw(w, cx);
    root.update(cx, |v, cx| v.act(Cmd::DismissHud, w, cx));
    draw(w, cx);
    let area = sample(cx).0;
    let at = |x, d| point(x, area.bottom() - px(d));
    for x in [area.left() + px(4.), area.right() - px(4.)] {
        for (d, near) in [
            (56., true),
            (84., true),
            (85., false),
            (57., false),
            (5., true),
        ] {
            hover(w, cx, at(x, d));
            draw(w, cx);
            ensure!(sample(cx).2 == near, "把手热区 x={x:?} d={d}");
        }
    }
    let corner = at(area.left() + px(6.), 14.);
    press(w, cx, corner, MouseButton::Left, 1);
    ensure!(
        matches!(
            root.read(cx).drag,
            Some(Drag::Picture(picture::Grab::Pan(..)))
        ),
        "底边误吞平移"
    );
    release(w, cx, corner, 1);
    ensure!(
        tab(cx, id).picture_zoom_active(Cmd::Fit(false)),
        "原地松手破坏适页模式"
    );
    press(w, cx, corner, MouseButton::Right, 1);
    ensure!(
        matches!(root.read(cx).modal, Modal::Bars(_)),
        "底边误吞右键"
    );
    draw(w, cx);
    shortcut(w, cx, "escape");
    let middle = at(area.center().x, 26.);
    hover(w, cx, middle);
    draw(w, cx);
    click(w, cx, middle);
    draw(w, cx);
    ensure!(
        root.read(cx).tracks.geometry(0).is_some(),
        "居中把手未展开底栏"
    );
    state(cx).config.reduce_motion = motion;
    println!("经典底栏左右边缘 56/84、底边平移与右键、中心展开通过");
    Ok(())
}

/// 首图、切换、原像素层和关闭保护使用真实 GPUI 场景，不调用文件对话框。
/// 计时起于创建隐藏窗口之后，不计测试样本复制、桌面合成或进程启动。
pub fn image_run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let root = cx.entity();
    let handle = w.window_handle();
    let mut hover_start = Instant::now();
    let start = Instant::now();
    cx.spawn(async move |_, cx| {
        let mut stage = 0;
        #[cfg(windows)]
        let mut native_test = NativeDrag::default();
        let mut fixture = PathBuf::new();
        let mut unsaved = 0;
        let mut tree_serial = 0;
        let mut first = 0;
        let mut zoom = 0.;
        let mut times = vec![];
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(4))
                .await;
            // 批量检查在真正的新窗中继续派发事件；原窗的三栏布局和未保存标签必须还在。
            let in_batch = matches!(stage, 17..=20 | 23);
            let batch_window = if in_batch {
                cx.update(|cx| {
                    cx.windows().into_iter().find_map(|h| {
                        let win = h.downcast::<WorkspaceWindow>()?;
                        (h != handle && win.read(cx).ok()?.has_image_editor(cx))
                            .then(|| (h, win.entity(cx).unwrap()))
                    })
                })
            } else {
                None
            };
            let target = batch_window.as_ref().map_or(handle, |(h, _)| *h);
            let result = target.update(cx, |_, w, cx| -> anyhow::Result<bool> {
                use anyhow::ensure;
                ensure!(start.elapsed().as_secs() < 30, "看图检查超时，阶段 {stage}");
                let root = if in_batch {
                    let Some((_, other)) = &batch_window else {
                        return Ok(false);
                    };
                    ensure!(
                        root.read(cx)
                            .split
                            .as_ref()
                            .is_some_and(|s| s.panes.len() == 3)
                            && tab(cx, unsaved).dirty(&app(cx).notes)
                            && !root.read(cx).has_image_editor(cx),
                        "批量编辑影响了原窗口"
                    );
                    ensure!(other.read(cx).nav.tabs.len() == 1);
                    other
                } else {
                    &root
                };
                let at = Instant::now();
                draw(w, cx);
                if stage == 22 {
                    // 等待错误文件头的文本重试。先切到外部图片，晚到的新签不能抢焦点。
                    let view = root.read(cx);
                    if view.loading != 0 {
                        return Ok(false);
                    }
                    ensure!(
                        view.nav.active == Some(first) && view.nav.tabs.len() == 3,
                        "重试抢焦点或重复建签"
                    );
                    let second = view.nav.tabs[2];
                    ensure!(
                        tab(cx, second).text().is_some(),
                        "错误 PDF 头未转入文本试读"
                    );
                    root.update(cx, |v, cx| v.activate(second, w, cx));
                    stage = 14;
                    return Ok(false);
                }
                // 从主页选择器返回后的入口开始，使用独立子目录，避免依赖真实文件排列。
                if (11..=16).contains(&stage) {
                    let view = root.read(cx);
                    let id = view.nav.active.expect("文件夹或文档标签");
                    let entry = tab(cx, id);
                    let Some(tree) = entry.tree.as_ref() else {
                        return Ok(false);
                    };
                    let folder = fixture.join("子目录");
                    let deep = folder.join("第一卷");
                    let sibling = fixture.join("旁支");
                    let other = sibling.join("一.txt");
                    let one = deep.join("一.txt");
                    let two = deep.join("二.txt");
                    match stage {
                        11 => {
                            ensure!(view.folder_home(cx) == Some(id) && view.nav.tabs.len() == 2);
                            let Some(i) = tree.index_of(&folder) else {
                                return Ok(false);
                            };
                            let j = tree.index_of(&sibling).expect("根下有兄弟目录");
                            tree_serial = tree.serial;
                            root.update(cx, |v, cx| {
                                v.pick_entry(id, i, false, w, cx);
                                v.pick_entry(id, j, false, w, cx);
                            });
                            stage += 1;
                        }
                        12 => {
                            ensure!(view.folder_home(cx) == Some(id) && view.nav.tabs.len() == 2);
                            if !tree.expanded(&deep) {
                                if let Some(i) = tree.index_of(&deep) {
                                    root.update(cx, |v, cx| v.pick_entry(id, i, false, w, cx));
                                }
                                return Ok(false);
                            }
                            let (Some(i), Some(_)) = (tree.index_of(&one), tree.index_of(&other))
                            else {
                                return Ok(false);
                            };
                            root.update(cx, |v, cx| v.pick_entry(id, i, false, w, cx));
                            stage += 1;
                        }
                        13 if entry.path().as_ref() == Some(&one) => {
                            ensure!(
                                view.nav.tabs.len() == 2 && view.side,
                                "文件夹应原位进入文档"
                            );
                            ensure!(
                                tree.root == fixture && tree.serial == tree_serial,
                                "原位打开不应重读或更换父根"
                            );
                            ensure!(
                                tree.expanded(&folder)
                                    && tree.expanded(&deep)
                                    && tree.expanded(&sibling),
                                "深层与兄弟分支必须仍展开"
                            );
                            ensure!(
                                tree.index_of(&one).is_some_and(|i| tree.selected_at(i))
                                    && tree.index_of(&other).is_some_and(|i| !tree.selected_at(i)),
                                "应仅高亮当前文件而非旁支同名文件"
                            );
                            let probes = view.probes.clone();
                            let row = tree.index_of(&sibling).unwrap();
                            let set_root = probes[TREE_ROOT].get().center()
                                + point(px(0.), px(32. * row as f32));
                            unsaved = id;
                            entry
                                .text()
                                .unwrap()
                                .file
                                .borrow_mut()
                                .buf
                                .replace(0..0, "未保存");
                            // 目录和同名文件的右键都应锁定该行，不能冒泡到背后的主页或正文。
                            let other_row = tab(cx,id).tree.as_ref().unwrap().index_of(&other).unwrap();
                            for (index,path) in [(row,&sibling),(other_row,&other)] {
                                let pos=probes[TREE_ROOT].get().center()+point(px(-46.),px(32.*index as f32));
                                press(w,cx,pos,MouseButton::Right,1);
                                draw(w,cx);
                                root.update(cx,|v,cx|check_popup(v,path,w,cx))?;
                                ensure!(root.read(cx).popup_at_tree(path));
                                shortcut(w,cx,"escape");
                                draw(w,cx);
                            }
                            println!("文件树目录与同名文件右键命中原件，不冒泡 OK");
                            // 从真实行尾按钮进入不含正文的兄弟目录，再分别用 ↑ 和定位回到父树。
                            for back in [TREE_UP, TREE_LOCATE] {
                                hover(w, cx, set_root);
                                draw(w, cx);
                                click(w, cx, set_root);
                                draw(w, cx);
                                let tree = tab(cx, id).tree.as_ref().unwrap();
                                ensure!(
                                    tree.root == sibling
                                        && tree
                                            .index_of(&other)
                                            .is_some_and(|i| !tree.selected_at(i))
                                        && tab(cx, id).path().as_ref() == Some(&one)
                                        && tab(cx, id).dirty(&app(cx).notes),
                                    "设根不应影响正文、编辑状态或误选同名文件"
                                );
                                click(w, cx, probes[back].get().center());
                                draw(w, cx);
                                let tree = tab(cx, id).tree.as_ref().unwrap();
                                ensure!(
                                    tree.root == fixture
                                        && tree.expanded(&sibling)
                                        && tree.expanded(&deep)
                                        && tree.index_of(&one).is_some_and(|i| tree.selected_at(i)),
                                    "返回父树未恢复视图"
                                );
                            }
                            let i = tab(cx, id)
                                .tree
                                .as_ref()
                                .unwrap()
                                .index_of(&two)
                                .expect("同层文件未丢失");
                            root.update(cx, |v, cx| {
                                v.pick_entry(id, i, false, w, cx);
                                v.activate(first, w, cx);
                            });
                            stage = 22;
                        }
                        14 if entry.path().as_ref() == Some(&two) => {
                            ensure!(view.nav.tabs == [first, unsaved, id], "切换不能丢失修改");
                            ensure!(
                                tree.root == fixture
                                    && tree.serial != tree_serial
                                    && tree.expanded(&sibling)
                                    && tree.index_of(&two).is_some_and(|i| tree.selected_at(i)),
                                "未保存分叉未继承视图"
                            );
                            ensure!(
                                tab(cx, unsaved).text().unwrap().file.borrow().buf.text()
                                    == "未保存内容"
                            );
                            let Some(i) = tree.index_of(&one) else {
                                return Ok(false);
                            };
                            root.update(cx, |v, cx| v.pick_entry(id, i, true, w, cx));
                            stage += 1;
                        }
                        15 if entry.path().as_ref() == Some(&one) => {
                            ensure!(view.nav.tabs.len() == 4, "新标签模式不应替换来源标签");
                            ensure!(
                                tree.root == fixture
                                    && tree.expanded(&deep)
                                    && tree.expanded(&sibling)
                                    && tree.index_of(&one).is_some_and(|i| tree.selected_at(i)),
                                "新标签未继承父树"
                            );
                            let source = view.nav.tabs[2];
                            let i = tree.index_of(&sibling).expect("新标签缺少旁支");
                            root.update(cx, |v, cx| v.pick_entry(id, i, false, w, cx));
                            ensure!(
                                tab(cx, id)
                                    .tree
                                    .as_ref()
                                    .unwrap()
                                    .index_of(&other)
                                    .is_none()
                                    && tab(cx, source)
                                        .tree
                                        .as_ref()
                                        .unwrap()
                                        .index_of(&other)
                                        .is_some()
                                    && tab(cx, unsaved)
                                        .tree
                                        .as_ref()
                                        .unwrap()
                                        .index_of(&other)
                                        .is_some(),
                                "折叠新签不应影响其他标签"
                            );
                            println!("多层父树、旁支、原位高亮、新标签独立折叠与未保存保护通过");
                            // 同窗混排：不重建会话，右栏首次点击即激活，F10 和 Esc 不丢焦点。
                            root.update(cx, |v, cx| v.act(Cmd::Split(Some(first)), w, cx));
                            draw(w, cx);
                            ensure!(
                                root.read(cx)
                                    .split
                                    .as_ref()
                                    .is_some_and(|s| s.visible_ids().eq([id, first]))
                            );
                            shortcut(w, cx, "ctrl-f");
                            draw(w, cx);
                            ensure!(root.read(cx).modal == Modal::Search);
                            stage += 1;
                        }
                        16 if tab(cx, first).picture().unwrap().smoke_state().0 => {
                            let dims = w.viewport_size();
                            let center = point(dims.width * 0.75, dims.height * 0.5);
                            hover(w, cx, center);
                            click(w, cx, center);
                            draw(w, cx);
                            ensure!(root.read(cx).nav.reading() == Some(first), "双栏右侧未激活");
                            // 在隐藏窗口验证原生样式，避免仅检查菜单布尔值。
                            #[cfg(windows)]
                            {
                                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                                let hwnd = frame::hwnd(w).unwrap();
                                for on in [true, false] {
                                    root.update(cx, |v, cx| v.act(Cmd::Topmost, w, cx));
                                    ensure!(
                                        (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32
                                            & WS_EX_TOPMOST
                                            != 0)
                                            == on
                                    );
                                    root.update(cx, |v, cx| v.act(Cmd::LockWindow, w, cx));
                                    ensure!(root.read(cx).frame.locked == on);
                                }
                            }
                            shortcut(w, cx, "f10");
                            draw(w, cx);
                            ensure!(
                                root.read(cx).frame.bare && !root.read(cx).hud_visible(cx)
                            );
                            shortcut(w, cx, "escape");
                            draw(w, cx);
                            ensure!(!root.read(cx).frame.bare);
                            shortcut(w, cx, "ctrl-d");
                            draw(w, cx);
                            ensure!(root.read(cx).modal == Modal::Favorites);
                            root.update(cx, |v, _| v.field.set("测试收藏"));
                            shortcut(w, cx, "enter");
                            draw(w, cx);
                            ensure!(app(cx).config.favorites.last().unwrap().name == "测试收藏");
                            shortcut(w, cx, "escape");
                            root.update(cx, |v, cx| v.act(Cmd::Split(None), w, cx));
                            draw(w, cx);
                            ensure!(
                                root.read(cx).split.is_none()
                                    && tab(cx, unsaved).dirty(&app(cx).notes)
                            );
                            // 退出贴图后宽度取决于图片比例和 DPI；窄窗下第 3 个标签可能尚在
                            // 滚动区域外。先滚到目标，再按本帧实际命中范围拖动，不能假定固定横坐标。
                            let width = w.viewport_size().width;
                            for (index, right, n) in [(1, false, 2), (2, true, 3)] {
                                let from = root.read(cx).nav.tabs[index];
                                root.update(cx,|v,cx|{v.activate(from,w,cx);});
                                draw(w,cx);
                                let view = root.read(cx);
                                let start=view.tab_bounds(from).unwrap().center();
                                let end=point(if right{width-px(30.)}else{px(30.)},px(260.));
                                ensure!(start.x >= px(0.) && start.x < width,"标签仍在视口外：{start:?}");
                                hover(w, cx, start);
                                press(w, cx, start, MouseButton::Left, 1);
                                drag_tab(w, cx, end);
                                draw(w, cx);
                                let slot = if right { n - 1 } else { 0 };
                                ensure!(
                                    app(cx).tab_dock.is_some_and(|d| d.tab_id == from && d.column == Some(slot)),
                                    "缺少第 {n} 栏预览，{start:?} → {end:?}，布局 {:?}，判定 {:?}，已拖 {}，命中 {:?}",
                                    root.read(cx).chrome, root.read(cx).column_slot(from,end,w,cx),
                                    matches!(root.read(cx).drag,Some(Drag::Tab(_))),app(cx).tab_dock.map(|d|(d.tab_id,d.column))
                                );
                                release(w, cx, end, 1);
                                draw(w, cx);
                                ensure!(
                                    root.read(cx)
                                        .split
                                        .as_ref()
                                        .is_some_and(|s| s.panes.len() == n && s.panes[slot].active == from),
                                    "第 {n} 栏未落地"
                                );
                            }
                            ensure!(tab(cx, unsaved).dirty(&app(cx).notes));
                            println!(
                                "混合双栏、首次点击、无边框、收藏分组、拖入第三栏与脏标签保留通过"
                            );
                            let files = (0..4)
                                .map(|i| fixture.join(format!("样片{i}.png")))
                                .collect::<Vec<_>>();
                            for file in &files {
                                std::fs::write(file, include_bytes!("../../../assets/icon.png"))?;
                            }
                            picture::EditRequest::batch(files).open(cx);
                            stage = 17;
                        }
                        _ => {}
                    }
                    return Ok(false);
                }
                if in_batch {
                    let id = root.read(cx).nav.reading().unwrap();
                    let editor = &tab(cx, id).picture().unwrap().editor;
                    let Some((count, total)) = editor.smoke_batch() else {
                        return Ok(false);
                    };
                    match stage {
                        17 => {
                            ensure!((count, total) == (4, 4));
                            // 取消全部后，勾选第 2 行，Shift 点击第 3 行文字。
                            // 焦点仍在第 1 行：导出范围与预览必须互相独立。
                            click(w, cx, point(px(53.), px(150.)));
                            draw(w, cx);
                            click(w, cx, point(px(21.), px(275.)));
                            draw(w, cx);
                            let position = point(px(122.), px(343.));
                            let modifiers = Modifiers {
                                shift: true,
                                ..Default::default()
                            };
                            w.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button: MouseButton::Left,
                                    position,
                                    modifiers,
                                    click_count: 1,
                                    ..Default::default()
                                }),
                                cx,
                            );
                            w.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button: MouseButton::Left,
                                    position,
                                    modifiers,
                                    click_count: 1,
                                }),
                                cx,
                            );
                            stage += 1;
                        }
                        18 => {
                            ensure!(
                                (count, total) == (2, 4),
                                "Shift 连选结果错误：{count}/{total}"
                            );
                            // 用真实输入控件提交带双引号的目录，避免更改系统剪贴板。
                            let out = fixture.join("批量 输出");
                            std::fs::create_dir(&out)?;
                            let output = root.read(cx).probes[BATCH_OUTPUT].get();
                            ensure!(output.size.width > px(0.), "没有批量输出页签");
                            click(w, cx, output.center());
                            draw(w, cx);
                            let folder = root.read(cx).probes[BATCH_FOLDER].get();
                            ensure!(folder.size.width > px(0.), "没有输出目录输入框");
                            click(w, cx, folder.center());
                            ensure!(
                                root.read(cx).modal == Modal::BatchName(picture::NameField::Folder)
                            );
                            root.update(cx, |v, _| v.field.set(&format!("\"{}\"", out.display())));
                            shortcut(w, cx, "enter");
                            draw(w, cx);
                            shortcut(w,cx,"c");
                            draw(w,cx);
                            let center = tab(cx,id).picture().unwrap().editor.smoke_center();
                            let d = point(px(80.), px(60.));
                            press(w, cx, center - d, MouseButton::Left, 1);
                            drag_tab(w, cx, center + d);
                            release(w, cx, center + d, 1);
                            ensure!(tab(cx,id).picture().unwrap().editor.smoke_crop_draft(),"松手必须保留裁剪草稿");
                            shortcut(w,cx,"enter");
                            stage += 1;
                        }
                        19 => {
                            ensure!(editor.dirty(), "批量裁剪未生效");
                            // 规划之后才占用第二个目标，模拟真实的单项发布失败。
                            std::fs::create_dir(fixture.join("批量 输出/样片2-副本.png"))?;
                            shortcut(w, cx, "ctrl-s");
                            stage += 1;
                        }
                        20 => {
                            let out = fixture.join("批量 输出");
                            ensure!(editor.dirty() && editor.unfinished_batch());
                            ensure!(out.join("样片1-副本.png").is_file());
                            shortcut(w, cx, "ctrl-w");
                            draw(w, cx);
                            ensure!(root.read(cx).closing.is_some(), "部分成功后未提示");
                            shortcut(w, cx, "escape");
                            std::fs::remove_dir(out.join("样片2-副本.png"))?;
                            draw(w, cx);
                            // 点击顶栏最右侧的“重试失败项”，不能再次写入已成功的文件。
                            let retry = root.read(cx).probes[BATCH_RETRY].get();
                            ensure!(retry.size.width > px(0.), "重试按钮未显示");
                            click(w, cx, retry.center());
                            stage = 23;
                        }
                        _ => {
                            ensure!(!editor.dirty(), "未完成项重试失败");
                            println!("批量部分成功、关窗保护与仅重试失败项通过");
                            let out = fixture.join("批量 输出");
                            ensure!(
                                std::fs::read_dir(&out)?.count() == 2,
                                "勾选范围与导出数量不符"
                            );
                            for i in [1, 2] {
                                let image = asakoview_image::decode(
                                    &out.join(format!("样片{i}-副本.png")),
                                )?;
                                ensure!(image.width() < 256 && image.height() < 256);
                            }
                            shortcut(w, cx, "delete");
                            ensure!(
                                tab(cx, id).picture().unwrap().editor.smoke_batch() == Some((0, 2))
                            );
                            ensure!(
                                std::fs::read(fixture.join("样片1.png"))?
                                    == include_bytes!("../../../assets/icon.png")
                            );
                            println!(
                                "批量勾选、Shift 连选、路径输入、跨图裁剪、导出与安全移除通过"
                            );
                            return Ok(true);
                        }
                    }
                    return Ok(false);
                }
                let Some(id) = root.read(cx).nav.reading() else {
                    return Ok(false);
                };
                let p = tab(cx, id).picture().unwrap();
                let (available, double, native) = p.smoke_state();
                ensure!(root.read(cx).nav.tabs == [id], "切图不应另开标签");
                if stage > 0 {
                    ensure!(id == first, "切图不应替换标签");
                }
                let screen = w.viewport_size();
                match stage {
                    0 if available && p.files.len() >= 2 => {
                        first = id;
                        println!(
                            "图片首屏场景 {:.1} ms · {} 张",
                            start.elapsed().as_secs_f64() * 1000.,
                            p.files.len()
                        );
                        root.update(cx, |v, cx| v.act(Cmd::Jump(0), w, cx));
                        check_picture_edges(root, id, w, cx)?;
                        #[cfg(windows)]
                        {
                            native_test.start(w)?;
                            shortcut(w, cx, "f10");
                            draw(w, cx);
                            stage = 50;
                        }
                        #[cfg(not(windows))]
                        {
                            stage = 1;
                        }
                    }
                    #[cfg(windows)]
                    50..=53 if available && !root.read(cx).frame.moving()
                        && (stage!=52 || (root.read(cx).frame.paper_settled!=0 && !frame::tracking(w))) => {
                        if stage == 52 {
                            native_test.last_zoom = p.zoom_percent();
                        }
                        if stage == 53 {
                            ensure!(
                                (native_test.last_zoom - p.zoom_percent()).abs() < 0.001,
                                "退出贴图后倍率改变"
                            );
                        }
                        native_test.check(&mut stage, w, cx, p.aspect().unwrap(),root.read(cx).chrome.reader.actual)?;
                    }
                    1 if available => {
                        zoom = p.zoom_percent();
                        scroll(w, cx, false, 2.);
                        stage = 2;
                    }
                    2 if p.zoom_percent() > zoom => {
                        shortcut(w, cx, "ctrl-0");
                        stage = 3;
                    }
                    3 if native => {
                        ensure!(p.zoom_percent() == 100.);
                        times.push(at.elapsed().as_secs_f64() * 1000.);
                        let mid = point(screen.width * 0.5, screen.height * 0.5);
                        if times.len() == 1 {
                            press(w, cx, mid, MouseButton::Left, 1);
                        }
                        let pos = mid + point(px(times.len() as f32 * 4.), px(40.));
                        drag_tab(w, cx, pos);
                        if times.len() == 60 {
                            release(w, cx, pos, 1);
                            times.sort_by(f64::total_cmp);
                            println!(
                                "原图拖动 60 帧场景 · P50 {:.2} ms / P95 {:.2} ms",
                                times[29], times[56]
                            );
                            let picture = tab(cx, id).picture().unwrap();
                            let tile = picture.smoke_tile().unwrap().clone();
                            let next = picture.files[1].clone();
                            root.update(cx, |v, cx| {
                                v.add_picture(next, true, false, None, w, cx);
                                let other = v.nav.reading().unwrap();
                                v.remove_confirmed(other, false, w, cx);
                            });
                            let picture = tab(cx, id).picture().unwrap();
                            ensure!(
                                picture.zoom_percent() == 100.
                                    && picture
                                        .smoke_tile()
                                        .is_some_and(|img| Arc::ptr_eq(img, &tile)),
                                "切回后原图块或缩放丢失"
                            );
                            println!("新标签往返复用同一块 100% 图片纹理");
                            shortcut(w, cx, "ctrl-c");
                            ensure!(root.read(cx).copying, "图片复制快捷键没有启动");
                            stage = 40;
                        }
                    }
                    40 if !root.read(cx).copying => {
                        let toast = root.read(cx).toast.as_ref().expect("复制结果");
                        ensure!(
                            toast.message.starts_with("已复制图片"),
                            "图片复制失败：{}",
                            toast.message
                        );
                        println!("{}", toast.message);
                        shortcut(w, cx, "right");
                        stage = 4;
                    }
                    4 if available => {
                        ensure!(p.index == 1, "方向键应切到下一张");
                        scroll(w, cx, true, 1.);
                        stage = 5;
                    }
                    5 if available => {
                        ensure!(p.index == 0, "Ctrl+滚轮应切回第一张");
                        let last = p.files.len() - 1;
                        let number = root.read(cx).probes[HUD_COUNTER].get().center();
                        scroll_at(w, cx, number, false, -1.);
                        ensure!(tab(cx, id).picture().unwrap().index == 1, "经典底栏页数下滚未切到下一张");
                        scroll_at(w, cx, number, false, 1.);
                        ensure!(tab(cx, id).picture().unwrap().index == 0, "经典底栏页数上滚未回到上一张");
                        shortcut(w, cx, "left");
                        ensure!(
                            tab(cx, id).picture().unwrap().index == last,
                            "首张向左应循环到末张"
                        );
                        shortcut(w, cx, "right");
                        ensure!(
                            tab(cx, id).picture().unwrap().index == 0,
                            "末张向右应循环到首张"
                        );
                        root.update(cx, |v, cx| {
                            ensure!(prefs(cx).pictures.classic_bar, "首次看图应使用经典底栏");
                            set_pref_leaf(cx,"pictures.classic_bar",false);
                            v.act(Cmd::Layout(PageLayoutMode::Double), w, cx);
                            // 强制从双页配置冷开，避免沿用单页已缓存的 Full，才能实测 8K 分流。
                            v.act(Cmd::PictureReload, w, cx);
                            Ok::<_, anyhow::Error>(())
                        })?;
                        stage = 6;
                    }
                    6 if double && available => {
                        println!("双页原件显示计划：{:?}", p.smoke_plans());
                        // 浮条按正文居中，进入底边后等待淡入完成，不用旧版固定栏的整窗坐标。
                        hover(w, cx, point(screen.width * 0.5, screen.height - px(32.)));
                        stage = 60;
                    }
                    60 if available => {
                        let y = screen.height - px(65.);
                        let start = point(screen.width * 0.5 - px(290.), y);
                        let pos = point(screen.width * 0.5 + px(298.), y);
                        press(w, cx, start, MouseButton::Left, 1);
                        if !matches!(
                            root.read(cx).drag,
                            Some(Drag::Picture(picture::Grab::Strip(..)))
                        ) {
                            release(w, cx, start, 1);
                            return Ok(false);
                        }
                        drag_tab(w, cx, pos);
                        release(w, cx, pos, 1);
                        stage = 7;
                    }
                    7 if available => {
                        ensure!(p.index + 1 == p.files.len(), "拖条应抵达末张");
                        // 双页拖到末张后循环到第一组，再向前应显示完整末组或落单末张。
                        let first = usize::from(p.spread.cover);
                        let last = first + (p.files.len() - 1 - first) / 2 * 2;
                        shortcut(w, cx, "right");
                        ensure!(
                            tab(cx, id).picture().unwrap().index == 0,
                            "双页未循环至第一组"
                        );
                        shortcut(w, cx, "left");
                        ensure!(
                            tab(cx, id).picture().unwrap().index == last,
                            "双页未循环至末组"
                        );
                        let number = root.read(cx).probes[HUD_COUNTER].get().center();
                        scroll_at(w, cx, number, false, -1.);
                        ensure!(tab(cx, id).picture().unwrap().index == 0, "浮动底栏双页向后未循环");
                        scroll_at(w, cx, number, false, 1.);
                        ensure!(tab(cx, id).picture().unwrap().index == last, "浮动底栏双页向前未循环");
                        println!("悬停页数滚轮 · 经典单页与浮动双页切图通过");
                        root.update(cx, |_, cx| set_pref_leaf(cx,"pictures.classic_bar",true));
                        draw(w, cx);
                        let y = screen.height - px(46.);
                        press(w, cx, point(px(18.), y), MouseButton::Left, 1);
                        let pos = point(screen.width - px(18.), y);
                        drag_tab(w, cx, pos);
                        release(w, cx, pos, 1);
                        ensure!(
                            tab(cx, id).picture().unwrap().index + 1 == tab(cx, id).page_count(),
                            "经典底栏应抵达末张"
                        );
                        root.update(cx, |_, cx| set_pref_leaf(cx,"pictures.classic_bar",false));
                        shortcut(w, cx, "ctrl-e");
                        stage = 8;
                    }
                    8 if p.editor.active() && !p.editor.busy() => {
                        // 临时目录下明确不存在的 EXE：跑到真实错误处理，不启动用户机器上的程序。
                        let missing = p.path.with_file_name("不存在的 外编.exe");
                        ensure!(!missing.exists());
                        state(cx).config.external_image_editor = Some(config::ExternalImageEditor {
                            executable: missing,
                            ctrl_e: false,
                        });
                        root.update(cx, |v, _| v.toast = None);
                        draw(w, cx);
                        let button = root.read(cx).probes[EXTERNAL_EDITOR].get();
                        ensure!(button.size.width > px(0.) && button.right() <= screen.width);
                        click(w, cx, button.center());
                        stage = 81;
                    }
                    81 if root.read(cx).toast.is_some() => {
                        ensure!(root.read(cx).toast.as_ref().unwrap().message.contains("无法启动外部编辑器"));
                        ensure!(p.editor.active() && !p.editor.dirty(), "失败不应丢失原编辑会话");
                        shortcut(w, cx, "a");
                        draw(w, cx);
                        let rail = root.read(cx).probes[BRIGHTNESS].get();
                        ensure!(rail.size.width > px(200.), "调色滑块未展开：{rail:?}");
                        press(w, cx, rail.center(), MouseButton::Left, 1);
                        let end = rail.center() + point(px(31.), px(0.));
                        drag_tab(w, cx, end);
                        draw(w, cx);
                        release(w, cx, end, 1);
                        ensure!(tab(cx, id).picture().unwrap().editor.dirty(), "首次拖动未自动建层");
                        shortcut(w, cx, "ctrl-z");
                        ensure!(!tab(cx, id).picture().unwrap().editor.dirty(), "一笔调色必须只需一次撤销");
                        println!("调色工具、全宽滑块、自动建层与单次撤销通过");
                        shortcut(w,cx,"c");
                        draw(w,cx);
                        let center = tab(cx,id).picture().unwrap().editor.smoke_center();
                        let d = point(px(24.), px(28.));
                        press(w, cx, center - d, MouseButton::Left, 1);
                        drag_tab(w, cx, center + d);
                        release(w, cx, center + d, 1);
                        ensure!(tab(cx,id).picture().unwrap().editor.smoke_crop_draft());
                        shortcut(w,cx,"enter");
                        stage = 9;
                    }
                    9 if p.editor.dirty() && !p.editor.busy() => {
                        shortcut(w, cx, "ctrl-w");
                        ensure!(root.read(cx).closing.is_some(), "未导出时应先提醒");
                        draw(w, cx);
                        shortcut(w, cx, "enter");
                        ensure!(
                            root.read(cx).closing.is_none()
                                && tab(cx, id).picture().unwrap().editor.dirty(),
                            "回车应继续编辑，不应丢弃"
                        );
                        shortcut(w, cx, "ctrl-w");
                        shortcut(w, cx, "escape");
                        shortcut(w, cx, "ctrl-z");
                        stage = 10;
                    }
                    10 if !p.editor.busy() => {
                        ensure!(!p.editor.dirty(), "撤销后应回到原图");
                        fixture = p.path.parent().unwrap().join("树测试");
                        let dir = fixture.join("子目录/第一卷");
                        std::fs::create_dir_all(&dir)?;
                        std::fs::create_dir_all(fixture.join("旁支"))?;
                        std::fs::write(fixture.join("旁支/一.txt"), "同名文件")?;
                        std::fs::write(dir.join("一.txt"), "内容")?;
                        // 让兼容探测先判成 PDF、打开失败后重试文本，覆盖原树上下文交接。
                        std::fs::write(dir.join("二.txt"), "%PDF-1.7\n第二份")?;
                        println!("同标签切图、双页、拖条、编辑、关闭保护与撤销通过");
                        shortcut(w, cx, "escape");
                        draw(w, cx);
                        press(w, cx, point(px(400.), px(250.)), MouseButton::Right, 1);
                        draw(w, cx);
                        ensure!(
                            matches!(root.read(cx).modal, Modal::Bars(_)),
                            "图片缺少右键菜单"
                        );
                        check_title(root.read(cx),w)?;
                        let path=tab(cx,id).picture().unwrap().path.clone();
                        root.update(cx,|v,cx|check_popup(v,&path,w,cx))?;
                        let more=root.read(cx).probes[MORE].get();
                        ensure!(more.size.height>=px(24.));
                        hover(w,cx,more.center());
                        hover_start=Instant::now();
                        stage=83;
                    }
                    83=>{
                        let depth=root.read(cx).menu_depth();
                        if depth<2{
                            ensure!(hover_start.elapsed()<Duration::from_secs(2),"悬停未展开子菜单");
                            return Ok(false)
                        }
                        ensure!(hover_start.elapsed()>=Duration::from_millis(100));
                        // 左键退一级，Esc 则关闭整组菜单；这一次 Esc 不能再穿透到图片标签。
                        shortcut(w,cx,"down");shortcut(w,cx,"left");draw(w,cx);
                        ensure!(root.read(cx).menu_depth()==1);
                        shortcut(w,cx,"right");draw(w,cx);
                        ensure!(root.read(cx).menu_depth()==2);
                        shortcut(w,cx,"escape");draw(w,cx);
                        ensure!(root.read(cx).modal == Modal::None && root.read(cx).menu_depth()==0);
                        ensure!(root.read(cx).nav.reading()==Some(id), "菜单 Esc 不应关闭图片");
                        press(w, cx, point(px(400.), px(250.)), MouseButton::Right, 1);
                        draw(w,cx);
                        ensure!(root.read(cx).menu_depth()==1);
                        println!("级联菜单 · 悬停展开、键盘进退与 Esc 只关菜单通过");
                        click(w, cx, point(px(45.), px(230.)));
                        ensure!(root.read(cx).modal == Modal::None, "空白点击应关闭菜单");
                        // 在同一个隐藏原生窗口里实际绘制工作台并点按首行，避免测试弹出用户窗口。
                        let surface=config::workbench::Surface::PictureToolbar;
                        root.update(cx,|v,cx|{
                            v.modal=Modal::Settings;v.settings_page=SettingsPage::Workbench;
                            v.switch_surface(surface,cx);
                        });
                        draw(w,cx);
                        let toggle=root.read(cx).probes[BENCH_VISIBLE].get();
                        ensure!(toggle.size.width>px(15.),"工作台首行未绘制");
                        click(w,cx,toggle.center());
                        draw(w,cx);
                        ensure!(app(cx).config.ordinary.workbench.surfaces.contains_key(&surface),"工作台显隐未写入");
                        shortcut(w,cx,"ctrl-z");
                        ensure!(!app(cx).config.ordinary.workbench.surfaces.contains_key(&surface),"工作台撤销未清空覆盖");
                        shortcut(w,cx,"ctrl-y");
                        ensure!(app(cx).config.ordinary.workbench.surfaces.contains_key(&surface));
                        shortcut(w,cx,"ctrl-z");
                        root.update(cx, |v, _| {v.toast = None;v.modal=Modal::None;});
                        draw(w,cx);
                        println!("工作台首行显隐、撤销和重做通过");
                        Preference::ExternalImageShortcut(true).apply(state(cx), None)?;
                        shortcut(w, cx, "ctrl-e");
                        stage = 82;
                    }
                    // 第一次快捷编辑覆盖刚切图的冷入口；独立开窗则等到全分辨率源就绪再交接。
                    82 if root.read(cx).toast.is_some() && p.strip_frame().1 => {
                        ensure!(!p.editor.active(), "委托 Ctrl+E 时不应进入内置编辑器");
                        ensure!(root.read(cx).toast.as_ref().unwrap().message.contains("无法启动外部编辑器"));
                        println!("单图外部编辑按钮、Ctrl+E 委托及程序失效反馈通过");
                        state(cx).config.external_image_editor = None;
                        Preference::EditImageWindow.apply(state(cx), None)?;
                        shortcut(w, cx, "ctrl-e");
                        stage = 21;
                    }
                    21 => {
                        ensure!(
                            !p.editor.active() && root.read(cx).nav.tabs == [id],
                            "新窗编辑不应改动原标签"
                        );
                        let Some(other) = cx
                            .windows()
                            .into_iter()
                            .filter(|&h| h != handle)
                            .filter_map(|h| h.downcast::<WorkspaceWindow>())
                            .find(|h| h.read(cx).is_ok_and(|v| v.has_image_editor(cx)))
                        else {
                            return Ok(false);
                        };
                        let v = other.read(cx)?;
                        let edit_id = v.nav.reading().unwrap();
                        let edited = tab(cx, edit_id).picture().unwrap();
                        ensure!(edited.path == p.path && edited.editor.detached && edit_id != id);
                        if edited.editor.busy() {
                            return Ok(false);
                        }
                        if let Some(shared) = edited.editor.smoke_shares_source(p) {
                            ensure!(shared, "独立窗口应该共享全分辨率原图");
                            println!("独立窗口与原看图标签共享同一份全分辨率 Arc");
                        }
                        let snapshot = v.session_snapshot(true, cx);
                        state(cx).config.keep_open_files = true;
                        state(cx).config.store_session(vec![fixture.clone()], 0);
                        state(cx).record_windows(vec![snapshot], true);
                        ensure!(
                            app(cx).config.last_session.files == [fixture.clone()],
                            "编辑窗口不应覆盖阅读恢复记录"
                        );
                        other.update(cx, |_, w, _| w.remove_window())?;
                        println!("当前图片按偏好独立开窗、原图和阅读会话保留通过");
                        root.update(cx, |v, cx| v.show_directory(fixture.clone(), false, w, cx));
                        stage = 11;
                    }
                    _ => {}
                }
                Ok(false)
            });
            match result {
                Ok(Ok(false)) => continue,
                Ok(Ok(true)) => ok.set(true),
                Err(err) | Ok(Err(err)) => eprintln!("图片冒烟失败，阶段 {stage}：{err:#}"),
            }
            cx.update(|cx| cx.quit());
            break;
        }
    })
    .detach();
}
/// 隐藏窗口，不调用外部转换器、不碰剪贴板。单击真实备注控件，按真实坐标拖选。
pub fn deck_run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let root = cx.entity();
    let handle = w.window_handle();
    let start = Instant::now();
    cx.spawn(async move |_, cx| {
        let mut stage = 0;
        let mut page = 0;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(12))
                .await;
            let result = handle.update(cx, |_, w, cx| -> anyhow::Result<bool> {
                use anyhow::ensure;
                ensure!(start.elapsed().as_secs() < 25, "演示文稿冒烟超时");
                draw(w, cx);
                let Some(id) = root.read(cx).nav.reading() else {
                    return Ok(false);
                };
                let entry = tab(cx, id);
                let s = entry.pdf().ok_or_else(|| anyhow::anyhow!("错误分流"))?;
                ensure!(
                    s.meta.kind == DocumentKind::Presentation
                        && s.meta.path == entry.path().unwrap()
                        && s.deck.is_some()
                );
                let view = root.read(cx);
                match stage {
                    0 if !s.painted.is_empty() => {
                        ensure!(
                            s.paged == Some(0)
                                && s.fitted == Some(false)
                                && s.meta.pages.len() >= 2
                                && !s.meta.outline.is_empty()
                        );
                        ensure!(
                            !view.supports(Cmd::SavePdf(false), cx)
                                && view.supports(Cmd::SavePdf(true), cx)
                                && !entry.dirty(&app(cx).notes)
                        );
                        ensure!(!view.supports(Cmd::Pen, cx) && view.supports(Cmd::PaperMenu, cx));
                        let notes = s
                            .deck
                            .as_ref()
                            .unwrap()
                            .notes_page()
                            .ok_or_else(|| anyhow::anyhow!("需要有讲稿的样本"))?;
                        page = notes;
                        root.update(cx, |v, cx| v.act(Cmd::Jump(page), w, cx));
                        stage = 1;
                    }
                    1 if s.current() == page && s.motion.is_none() => {
                        let b = view.probes[SPEAKER].get();
                        ensure!(b.size.width > px(24.));
                        click(w, cx, b.center());
                        stage = 2;
                    }
                    2 => {
                        let b = view.probes[NOTES].get();
                        ensure!(b.size.height > px(60.) && view.deck_height(id, cx) > 100.);
                        let p = b.origin + point(px(17.), px(15.));
                        let q = p + point(px(88.), px(0.));
                        press(w, cx, p, MouseButton::Left, 1);
                        drag_tab(w, cx, q);
                        release(w, cx, q, 1);
                        stage = 3;
                    }
                    3 => {
                        ensure!(
                            s.deck.as_ref().unwrap().selected(page).is_some(),
                            "讲稿拖选未命中"
                        );
                        shortcut(w, cx, "f10");
                        stage = 4;
                    }
                    4 => {
                        ensure!(view.frame.bare && view.deck_height(id, cx) == 0.);
                        shortcut(w, cx, "escape");
                        draw(w, cx);
                        shortcut(w, cx, "ctrl-e");
                        stage = 5;
                    }
                    5 if s.source.active && !s.source.pages.is_empty() => {
                        ensure!(!entry.capabilities().editable);
                        shortcut(w, cx, "ctrl-e");
                        stage = 6
                    }
                    6 if !s.source.active => {
                        ensure!(s.current() == page);
                        shortcut(w, cx, "f11");
                        stage = 7
                    }
                    7 => {
                        ensure!(view.clean && view.deck_height(id, cx) == 0.);
                        shortcut(w, cx, "f11");
                        root.update(cx, |v, cx| v.act(Cmd::Next, w, cx));
                        stage = 8;
                    }
                    8 if s.motion.is_none() => {
                        ensure!(s.current() == (page + 1).min(s.meta.pages.len() - 1));
                        println!("演示文稿：单页、只读、备注拖选、F10、Ctrl+E、F11、翻页通过");
                        return Ok(true);
                    }
                    _ => {}
                }
                Ok(false)
            });
            match result {
                Ok(Ok(false)) => continue,
                Ok(Ok(true)) => ok.set(true),
                other => eprintln!("演示文稿冒烟失败 {stage}: {other:?}"),
            }
            cx.update(|cx| cx.quit());
            break;
        }
    })
    .detach();
}
/// 通过实际热区走完整指针序列，供扩展图集与原生阅读器共用。
pub(crate) fn drag_strip(w: &mut Window, cx: &mut App, from: Point<Pixels>, to: Point<Pixels>) {
    press(w, cx, from, MouseButton::Left, 1);
    drag_tab(w, cx, to);
    release(w, cx, to, 1);
}
fn drag_tab(w: &mut Window, cx: &mut App, position: Point<Pixels>) {
    w.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }),
        cx,
    );
}
// 主动清空上一帧读数，确保消失测试不是拿缓存的脏状态作判断。
fn check_dot(
    root: &Entity<WorkspaceWindow>,
    w: &mut Window,
    cx: &mut App,
    dirty: bool,
) -> anyhow::Result<()> {
    let probes = root.read(cx).probes.clone();
    probes[ACTIVE_DOT].set(Default::default());
    draw(w, cx);
    let dot = probes[ACTIVE_DOT].get();
    let diameter = if dirty { px(7.) } else { px(0.) };
    anyhow::ensure!(
        dot.size == size(diameter, diameter),
        "活动标签脏点异常：dirty={dirty}, {dot:?}"
    );
    if dirty {
        let bounds = root.read(cx).strip.bounds();
        anyhow::ensure!(
            dot.left() >= bounds.left() && dot.right() <= bounds.right(),
            "活动标签脏点被栏裁剪：{dot:?}，{bounds:?}"
        );
    }
    Ok(())
}
// 用独立的客户区转换构造目标栏上的真实松键位置（并非直接指定目标或插槽）。
fn on_bar(source: &Window, dest: &Window, x: f32, y: f32) -> Point<Pixels> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::{ClientToScreen, ScreenToClient},
        };
        let mut p = POINT {
            x: (x * dest.scale_factor()).round() as i32,
            y: (y * dest.scale_factor()).round() as i32,
        };
        unsafe {
            assert_ne!(ClientToScreen(tray::native(dest).unwrap(), &mut p), 0);
            assert_ne!(ScreenToClient(tray::native(source).unwrap(), &mut p), 0);
        }
        point(px(p.x as f32), px(p.y as f32)) / source.scale_factor()
    }
    #[cfg(not(windows))]
    {
        dest.bounds().origin + point(px(x), px(y)) - source.bounds().origin
    }
}
fn dock_back(main: gpui::AnyWindowHandle, cx: &mut App) -> anyhow::Result<()> {
    use anyhow::ensure;
    let source = cx.windows().into_iter().find(|&h| h != main).unwrap();
    let src = source.downcast::<WorkspaceWindow>().unwrap().entity(cx)?;
    let dst = main.downcast::<WorkspaceWindow>().unwrap().entity(cx)?;
    let id = src.read(cx).nav.active.unwrap();
    ensure!(src.read(cx).nav.tabs == [id] && tab(cx, id).owner == src.entity_id());
    let mut expected = dst.read(cx).nav.tabs.clone();
    // PDF 拖到末尾；文本拖进横向滚掉一整格的多标签栏中间。
    let scrolled = usize::from(tab(cx, id).text().is_some());
    let slot = scrolled + 1;
    expected.insert(slot, id);
    let prev = app(cx).config.reduce_motion;
    state(cx).config.reduce_motion = true;
    source.update(cx, |_, w, cx| -> anyhow::Result<()> {
        draw(w, cx);
        let start = src.read(cx).strip.bounds().center();
        main.update(cx, |_, w, cx| draw(w, cx))?;
        // 按目标签真实边界验证插线；即使可用空间足够不滚动也能验证中间缝隙。
        let prior = dst.read(cx).nav.tabs[slot - 1];
        let cell = dst.read(cx).strip.tab_bounds(prior).unwrap();
        let left = cell.left();
        let expected_line = cell.right();
        let end = main.update(cx, |_, other, _| {
            on_bar(w, other, f32::from(expected_line) - 5., 16.)
        })?;
        // 两扇隐藏窗由 Windows 级联放置。源窗的固定 x 可能刚好落在目标窗左侧的
        // 分栏热区，正确的分栏提示反而会被判为残留。移到目标正文中央，保留后面
        // 的右边缘插栏测试，分别验证「离开插槽」和「主动停靠」两种真实手势。
        let away = main.update(cx, |_, other, _| {
            let size = other.viewport_size();
            on_bar(
                w,
                other,
                f32::from(size.width) / 2.,
                f32::from(size.height) / 2.,
            )
        })?;
        draw(w, cx);
        press(w, cx, start, MouseButton::Left, 1);
        drag_tab(w, cx, end);
        ensure!(
            app(cx)
                .tab_dock
                .is_some_and(|d| d.target_window == main.window_id()
                    && d.insert_index == slot
                    && d.tab_id == id),
            "未命中插槽 {slot}：{end:?} {:?}",
            app(cx).tab_dock
        );
        let line = dst.read(cx).probes.clone();
        main.update(cx, |_, w, cx| draw(w, cx))?;
        let mark = line[DOCK_LINE].take();
        ensure!(
            mark.size.width == px(3.)
                && mark.size.height > px(20.)
                && (mark.center().x - expected_line).abs() <= px(1.),
            "插入线尺寸或位置错误：{mark:?}，应位于 {expected_line:?}"
        );
        draw(w, cx);
        if tab(cx, id).dirty(&app(cx).notes) {
            ensure!(
                src.read(cx).probes[GHOST_DOT].get().size == size(px(7.), px(7.)),
                "浮卡脏点消失"
            );
        }
        shortcut(w, cx, "escape");
        release(w, cx, end, 1);
        main.update(cx, |_, w, cx| draw(w, cx))?;
        ensure!(
            app(cx).tab_dock.is_none()
                && src.read(cx).drag.is_none()
                && line[DOCK_LINE].get().size.width == px(0.)
                && tab(cx, id).owner == src.entity_id(),
            "Esc 未清理停靠"
        );
        draw(w, cx);
        press(w, cx, start, MouseButton::Left, 1);
        drag_tab(w, cx, end);
        // 模拟捕获中断：没有 MouseUp，下一次移动已经没有左键。
        hover(w, cx, end);
        ensure!(
            app(cx).tab_dock.is_none() && src.read(cx).drag.is_none(),
            "中断遗留高亮"
        );
        draw(w, cx);
        press(w, cx, start, MouseButton::Left, 1);
        drag_tab(w, cx, end);
        drag_tab(w, cx, away);
        ensure!(app(cx).tab_dock.is_none());
        release(w, cx, away, 1);
        ensure!(
            src.read(cx).transferring.is_none(),
            "单标签源窗不应重复拆窗"
        );
        draw(w, cx);
        let text = tab(cx, id).text().map(|s| {
            (
                s.file.clone(),
                s.mode,
                s.flow.head,
                s.flow.anchor,
                s.flow.list.logical_scroll_top(),
            )
        });
        let view = tab(cx, id).pdf().map(|s| (s.current(), s.view.clone()));
        press(w, cx, start, MouseButton::Left, 1);
        let first = main.update(cx, |_, other, _| {
            on_bar(w, other, f32::from(left) + 8., 16.)
        })?;
        drag_tab(w, cx, first);
        ensure!(app(cx).tab_dock.is_some_and(|d| d.insert_index == scrolled));
        // 最后一次移动在可见首位，松键在相邻插槽：只信松键坐标。
        let drop = if view.is_some() {
            // 最后一次移动在标签栏；松键落在另一窗口的右页边缘，必须直接并排。
            main.update(cx, |_, other, _| {
                on_bar(w, other, f32::from(other.viewport_size().width) - 44., 320.)
            })?
        } else {
            end
        };
        if view.is_some() {
            drag_tab(w, cx, drop);
            let target = dst.read(cx);
            ensure!(
                app(cx).tab_dock.is_some_and(|d| d.column == Some(1)),
                "右边缘未命中：{drop:?} {:?}, current={:?} modal={:?} transfer={:?} opening={}",
                app(cx).tab_dock,
                target.nav.reading(),
                target.modal,
                target.transferring,
                target.opening.visible()
            );
        }
        release(w, cx, drop, 1);
        if view.is_some() {
            ensure!(
                dst.read(cx)
                    .split
                    .as_ref()
                    .is_some_and(|s| s.visible_ids().last() == Some(id)),
                "跨窗未并排，松键 {drop:?}，目标标签 {:?} / {:?} 源窗 {:?}",
                dst.read(cx).nav.tabs,
                dst.read(cx)
                    .split
                    .as_ref()
                    .map(|s| s.visible_ids().collect::<Vec<_>>()),
                src.read(cx).nav.tabs
            );
            main.update(cx, |_, other, cx| shortcut(other, cx, "ctrl-\\"))?;
            println!("跨窗拖到正文右侧并排 OK");
        }
        ensure!(
            app(cx).tab_dock.is_none()
                && dst.read(cx).nav.tabs == expected
                && dst.read(cx).nav.reading() == Some(id)
                && tab(cx, id).owner == dst.entity_id(),
            "合并位置或 owner 错误"
        );
        if let Some((file, mode, head, anchor, top)) = text {
            let s = tab(cx, id).text().unwrap();
            ensure!(
                Rc::ptr_eq(&file, &s.file)
                    && s.mode == mode
                    && s.flow.head == head
                    && s.flow.anchor == anchor
                    && s.flow.list.logical_scroll_top() == top
                    && head > 0
                    && top.item_ix > 0,
                "文本位置或缓冲丢失：{top:?}"
            );
        }
        if let Some((page, view)) = view {
            let s = doc(cx, id);
            ensure!(
                s.owner == dst.entity_id() && s.current() == page && s.view == view,
                "PDF 视口或 owner 丢失"
            );
        }
        Ok(())
    })??;
    state(cx).config.reduce_motion = prev;
    ensure!(cx.windows() == [main], "单标签源窗没有自动关闭");
    println!("跨窗首位/中间插槽、插入线、Esc、移离、单标签空放、松键重算、owner 和源窗关闭 OK");
    Ok(())
}
fn scroll(w: &mut Window, cx: &mut App, control: bool, lines: f32) {
    // 指针必须相对本帧实际正文中心偏右 43px，不能假设只有右侧缩略图占宽。
    let view = w.root::<WorkspaceWindow>().flatten().unwrap();
    let view = view.read(cx);
    let position = view.chrome.content.bounds().center() + point(px(43.), px(0.));
    scroll_at(w, cx, position, control, lines);
}
pub(crate) fn scroll_at(
    w: &mut Window,
    cx: &mut App,
    position: Point<Pixels>,
    control: bool,
    lines: f32,
) {
    w.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position,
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
    // 工作台把低频命令移到了更多菜单；沿本帧可见入口逐层点开，不能点击上次弹出位置。
    fn tool(&self, index: usize, w: &mut Window, cx: &mut App) -> anyhow::Result<()> {
        for _ in 0..3 {
            draw(w, cx);
            let b = self.root.read(cx).probes[index].get();
            anyhow::ensure!(b.size.width > px(0.), "没有工作台入口 {index}");
            click(w, cx, b.center());
            if !matches!(self.root.read(cx).modal, Modal::Bars(_)) {
                break;
            }
        }
        Ok(())
    }
    /// 在书桌覆盖层检查标题栏，避免为测按钮而扰动既有 6400% 纸面视口。
    fn chrome(&self, w: &mut Window, cx: &mut App) -> anyhow::Result<()> {
        use anyhow::ensure;
        let frame = |w: &mut Window, cx: &mut App| {
            w.refresh();
            w.draw(cx).clear(cx);
        };
        // 在真实两本 PDF 上走布局、组头、搜索和竖轨；不改变随后的拆窗样本。
        let before = self.root.read(cx).nav.tabs.clone();
        let active = self.root.read(cx).nav.active.unwrap();
        let region = self.root.read(cx).probes[TAB_DRAG].get();
        ensure!(
            region.size.width == px(80.)
                && self
                    .root
                    .read(cx)
                    .strip
                    .slots
                    .iter()
                    .all(|s| s.length >= 44. && s.length <= 200.),
            "自适应/固定拖窗区异常 {region:?}"
        );
        // 非活动签建组、真实热区拖入，预排期间不能提前修改成员或激活文档。
        let first = self
            .root
            .read(cx)
            .strip
            .tab_bounds(before[0])
            .unwrap()
            .center();
        press(w, cx, first, MouseButton::Right, 1);
        frame(w, cx);
        let new_group = self.root.read(cx).probes[NEW_GROUP].get();
        ensure!(new_group.size.width > px(0.), "标签右键缺少新建分组");
        click(w, cx, new_group.center());
        frame(w, cx);
        let Modal::Group(manual) = self.root.read(cx).modal else {
            anyhow::bail!("未进入分组编辑")
        };
        self.root.update(cx, |v, _| v.field.set("读书"));
        shortcut(w, cx, "enter");
        frame(w, cx);
        let strip = &self.root.read(cx).strip;
        let second = strip.tab_bounds(before[1]).unwrap().center();
        let head = point(
            strip.bounds().left() + px(strip.slots[0].length / 2.),
            second.y,
        );
        press(w, cx, second, MouseButton::Left, 1);
        drag_tab(w, cx, head);
        frame(w, cx);
        ensure!(self.root.read(cx).nav.members(manual) == before[..1]);
        release(w, cx, head, 1);
        frame(w, cx);
        ensure!(
            self.root.read(cx).nav.members(manual) == before
                && self.root.read(cx).nav.groups.group(manual).unwrap().title == "读书"
                && self.root.read(cx).nav.active == Some(active),
            "拖入分组失败"
        );
        self.root.update(cx, |v, cx| {
            v.nav.dissolve(None);
            v.organize_tabs(false, false, cx);
        });
        frame(w, cx);
        let g = self.root.read(cx).nav.groups.of(active).unwrap();
        ensure!(self.root.read(cx).nav.members(g) == before);
        let b = self.root.read(cx).strip.bounds();
        click(w, cx, point(b.left() + px(15.), b.center().y));
        frame(w, cx);
        ensure!(
            self.root.read(cx).strip.slots.len() == 2
                && self.root.read(cx).nav.active == Some(active),
            "折叠组未保留唯一活动代理"
        );
        let reduced = app(cx).config.reduce_motion;
        state(cx).config.reduce_motion = true;
        let axis = self.root.read(cx).probes[TAB_AXIS].get().center();
        click(w, cx, axis);
        frame(w, cx);
        ensure!(
            self.root
                .read(cx)
                .chrome
                .tab_rail
                .is_some_and(|r| r.w == 240.)
                && self.root.read(cx).strip.vertical,
            "垂直切换入口未响应"
        );
        self.root.update(cx, |v, cx| v.act(Cmd::TabPin, w, cx));
        frame(w, cx);
        ensure!(self.root.read(cx).chrome.tab_rail.unwrap().w == 44.);
        self.root.update(cx, |v, cx| {
            v.act(Cmd::TabPin, w, cx);
            v.act(Cmd::AllTabs, w, cx);
        });
        frame(w, cx);
        ensure!(self.root.read(cx).modal == Modal::AllTabs);
        shortcut(w, cx, "escape");
        shortcut(w, cx, "ctrl-shift-,");
        frame(w, cx);
        ensure!(
            !self.root.read(cx).strip.vertical
                && self.root.read(cx).chrome.tab_rail.is_none()
                && self.root.read(cx).probes[TAB_DRAG].get() == region
        );
        state(cx).config.reduce_motion = reduced;
        self.root.update(cx, |v, cx| {
            v.nav.undo_groups();
            let manual = v.nav.new_group(before[0]);
            v.nav.assign(before[1], Some(manual));
            v.organize_tabs(true, false, cx);
            assert_eq!(v.nav.members(manual), before);
            v.organize_tabs(true, true, cx);
            assert_ne!(v.nav.groups.of(active), Some(manual));
            v.nav.undo_groups();
            assert_eq!(v.nav.members(manual), before);
            v.nav.dissolve(None);
            v.tab_ui.notice = None;
            cx.notify();
        });
        frame(w, cx);
        ensure!(
            self.root.read(cx).nav.tabs == before
                && self.root.read(cx).nav.active == Some(active)
                && self.root.read(cx).nav.home
        );
        println!(
            "右键建组与拖入、自适应、64px 拖窗区、垂直切换/收窄、折叠代理、类型与智能整理、手工保护与还原 OK"
        );
        let logo = point(px(23.), px(17.));
        click(w, cx, logo);
        ensure!(
            self.root.read(cx).modal == Modal::FileMenu,
            "Logo 未打开文件菜单"
        );
        frame(w, cx);
        click(w, cx, w.viewport_size().center());
        ensure!(
            self.root.read(cx).modal == Modal::None,
            "外部点击未关闭文件菜单"
        );
        frame(w, cx);
        click(w, cx, logo);
        shortcut(w, cx, "escape");
        ensure!(self.root.read(cx).modal == Modal::None);
        frame(w, cx);
        let desk = self.root.read(cx).probes[DESK].get().center();
        click(w, cx, desk);
        frame(w, cx);
        ensure!(self.root.read(cx).nav.reading().is_some());
        self.tool(THEME_PATH, w, cx)?;
        ensure!(
            self.root.read(cx).modal == Modal::ThemeMenu,
            "主题按钮未命中"
        );
        frame(w, cx);
        let sepia = self.root.read(cx).probes[SEPIA].get().center();
        click(w, cx, sepia);
        ensure!(
            app(cx).config.theme_id == "sepia"
                && app(cx).config.follow_system_theme
                && self.root.read(cx).modal == Modal::None,
            "主题直选未生效"
        );
        frame(w, cx);
        self.tool(THEME_PATH, w, cx)?;
        frame(w, cx);
        let follow = self.root.read(cx).probes[SYSTEM_THEME].get().center();
        click(w, cx, follow);
        ensure!(app(cx).config.follow_system_theme, "未启用跟随系统主题");
        // 仅替换测试进程的 GPUI 外观快照，不改系统主题或用户配置。
        let initial = app(cx).system_appearance;
        for (appearance, expected) in [
            (gpui::WindowAppearance::Dark, true),
            (gpui::WindowAppearance::Light, false),
        ] {
            state(cx).system_appearance = appearance;
            frame(w, cx);
            let current = active_theme(cx, &app(cx).config);
            ensure!(current.family.id == "sepia" && current.is_dark == expected);
        }
        state(cx).system_appearance = initial;
        self.root
            .update(cx, |v, cx| v.act(Cmd::FollowSystemTheme, w, cx));
        ensure!(active_theme(cx, &app(cx).config).family.id == "sepia");
        self.root
            .update(cx, |v, cx| v.act(theme_command("paper", cx), w, cx));
        frame(w, cx);
        let c = &app(cx).config;
        let policies = (c.toolbar, c.hud);
        let reduced = c.reduce_motion;
        state(cx).config.reduce_motion = true;
        let p = self.root.read(cx).probes[BARS].get().center();
        click(w, cx, p);
        frame(w, cx);
        let root = self.root.read(cx);
        ensure!(
            app(cx).config.bars_collapsed && root.header(cx) == 36. && !root.hud_visible(cx),
            "收展按钮未生效"
        );
        shortcut(w, cx, "ctrl-shift-b");
        frame(w, cx);
        let c = &app(cx).config;
        ensure!(
            !c.bars_collapsed
                && (c.toolbar, c.hud) == policies
                && self.root.read(cx).header(cx) == 78.,
            "收展改变了策略"
        );
        click(w, cx, desk);
        frame(w, cx);
        ensure!(self.root.read(cx).nav.home && self.root.read(cx).header(cx) == 36.);
        state(cx).config.reduce_motion = reduced;
        println!("文件菜单外部点击与 Esc、按 ID 主题直选、标题栏收展与快捷键 OK");
        Ok(())
    }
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
                ensure!(
                    !root.hud_state.dismissed && root.hud_state.opacity() == 0.,
                    "首次打开误弹底栏"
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
                let eye = doc(cx, id).displayed();
                press(w, cx, position, MouseButton::Left, 1);
                release(w, cx, position, 1);
                ensure!(
                    doc(cx, id).view == eye
                        && doc(cx, id).motion.is_none()
                        && doc(cx, id).selection.start.is_none(),
                    "点击未刹停或残留选区"
                );
                println!("像素流 1:1、Ended 无二次惯性、原生捏合与点击刹停 OK");
                self.last_y = doc(cx, id).displayed().scroll_y;
                self.since = Instant::now();
                self.stage = 1;
            }
            1 => {
                let eye = s.displayed().scroll_y;
                let y = s.view.scroll_y;
                ensure!(eye >= self.last_y && eye <= y, "连续滚轮显示态回退或越界");
                self.last_y = eye;
                let count = if self.scroll_frames.len() == 1 {
                    5.
                } else {
                    1.
                };
                let step = (s.dimensions.1 * 0.145).clamp(96., 132.);
                scroll(w, cx, false, -count);
                ensure!(
                    doc(cx, id).view.scroll_y - y >= step * f64::from(count) - 0.001,
                    "滚轮丢格"
                );
                if self.scroll_frames.len() == 24 {
                    self.scroll_frames.sort_by(f64::total_cmp);
                    println!(
                        "24 帧输入+绘制回调 {:.1} ms，隐藏窗口场景构建 p50 {:.3} / p95 {:.3} / max {:.3} ms",
                        self.since.elapsed().as_secs_f64() * 1000.,
                        self.scroll_frames[11],
                        self.scroll_frames[22],
                        self.scroll_frames[23]
                    );
                    let z = doc(cx, id).view.zoom();
                    let bookmarks = app(cx).config.bookmarks.clone();
                    for _ in 0..8 {
                        scroll(w, cx, true, 1.);
                    }
                    ensure!(app(cx).config.bookmarks == bookmarks, "逐格改写了书签");
                    ensure!(
                        (doc(cx, id).view.zoom() / z - 2f64.powf(8. / 4.6)).abs() < 0.00001,
                        "Ctrl 缩放丢格"
                    );
                    scroll(w, cx, true, -1.);
                    let s = edit(cx, id);
                    let t = Instant::now();
                    let at = s.frame(t).zoom();
                    ensure!(
                        s.frame(t + Duration::from_millis(5)).zoom() < at,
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
                    // 按 30Hz 推进至落点，不能用一个超长后台帧代替连续采样。
                    let s = edit(cx, id);
                    let target = s.view.clone();
                    let t = Instant::now();
                    for i in 1..=12 {
                        s.frame(t + Duration::from_secs_f64(i as f64 / 30.));
                    }
                    ensure!(s.displayed() == target && s.motion.is_none());
                    let (x, y, _) = s.dimensions;
                    let page = s
                        .layout
                        .visible(s.view.scroll_y + y / 2., 1., s.view.zoom())
                        .start;
                    let anchor = |s: &DocumentSession, v: &ViewportState| {
                        let p = s.layout.page_rect(page, v.zoom());
                        // 快滚停在缝里时，页边前的空隙保持屏幕像素，不除以倍率。
                        let dy = v.scroll_y + y / 2. - p.y;
                        (
                            (v.scroll_x + x / 2. + 43. - p.x) / v.zoom(),
                            if dy < 0. { dy } else { dy / v.zoom() },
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
                    let s = edit(cx, id);
                    let mid = s.frame(Instant::now() + Duration::from_millis(35));
                    let middle = anchor(s, &mid);
                    ensure!(
                        (middle.0 - old.0).abs() < 0.01 && (middle.1 - old.1).abs() < 0.01,
                        "中间帧锚点漂移 {old:?} → {middle:?}"
                    );
                    ensure!(
                        target.zoom() < mid.zoom() && mid.zoom() < MAX_ZOOM,
                        "缩放未平滑推进"
                    );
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
                let saved = Bookmark::capture(&s.meta.path, s.current(), &s.layout, &s.view);
                ensure!(
                    app(cx).config.bookmarks.contains(&saved),
                    "未保存合并后的缩放落点"
                );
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
                // 连续追随可能已画过下一档。只逐出测试页该档，确实制造冷缺口。
                let cold = Level::for_scale(view.zoom() * 0.625 * s.dimensions.2);
                let removed = state(cx).cache.lru.remove_where(|k| {
                    k.0.document == key.0.document
                        && k.0.page == key.0.page
                        && matches!(k.0.layer, Layer::Detail(t) if t.level == cold)
                });
                app_state::release(removed, Some(w), cx);
                edit(cx, id).pinch(center, 0.625, Instant::now());
                w.refresh();
                w.draw(cx).clear(cx);
                ensure!(
                    token.is_current() && doc(cx, id).painted.contains(&key),
                    "缩放丢失相邻级接力 {key:?}"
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
                self.root.update(cx, |v, cx| {
                    let other = *v.nav.tabs.iter().find(|&&i| i != id).unwrap();
                    v.activate(other, w, cx);
                    v.activate(id, w, cx);
                });
                ensure!(
                    state(cx)
                        .cache
                        .lru
                        .get(&key)
                        .is_some_and(|i| Arc::ptr_eq(i, &image)),
                    "切换 PDF 标签不应清除已渲染的高清纹理"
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
                check_title(root, w)?;
                let p = root.probes[DESK].get().center();
                // 右键非活动标签不能定位到正在读的 PDF。行类弹层共用同一入口，
                // 在窗口最右下触发，核对面板翻转、输出定位及 Escape 返回上一层。
                let tabs = root.strip.bounds();
                let index = root.nav.tabs.iter().position(|&t| t != id).unwrap();
                let other = root.nav.tabs[index];
                let target = tab(cx, other).path().unwrap();
                let pos = point(
                    tabs.left() + tabs.size.width * (0.25 + index as f32 * 0.5),
                    tabs.center().y,
                );
                press(w, cx, pos, MouseButton::Right, 1);
                draw(w, cx);
                self.root
                    .update(cx, |v, cx| check_popup(v, &target, w, cx))?;
                ensure!(self.root.read(cx).nav.reading() == Some(id));
                shortcut(w, cx, "escape");
                let dims = w.viewport_size();
                let corner = point(dims.width - px(1.), dims.height - px(1.));
                use overlays::context::Source;
                for (src, parent, output) in [
                    (Source::Tab(other), Modal::None, None),
                    (Source::Favorite, Modal::Favorites, None),
                    (Source::Workspace, Modal::Workspaces, None),
                    (Source::Batch, Modal::None, None),
                    (Source::Batch, Modal::None, tab(cx, id).path()),
                ] {
                    self.root.update(cx, |v, cx| {
                        v.show_popup(src, corner, Some(target.clone()), output, cx)
                    });
                    draw(w, cx);
                    self.root
                        .update(cx, |v, cx| check_popup(v, &target, w, cx))?;
                    shortcut(w, cx, "escape");
                    ensure!(self.root.read(cx).modal == parent, "行菜单没有回到原面板");
                }
                draw(w, cx);
                println!("非活动标签、收藏、工作区与批量原件/输出的菜单路径及贴边布局 OK");
                // 模拟在窗外丢失 MouseUp：重新进入时只派发一次未按键的移动，
                // 不允许继续拖动旧选区、分栏、文本或画布。
                for drag in [
                    Drag::Pan(p),
                    Drag::Select(p),
                    Drag::Text(id, p, false),
                    Drag::Split(0),
                    Drag::Field(0),
                    Drag::FindScroll(id, 0.),
                ] {
                    self.root.update(cx, |v, _| {
                        v.drag = Some(drag);
                        v.drag_button = MouseButton::Middle;
                    });
                    hover(w, cx, p);
                    let v = self.root.read(cx);
                    ensure!(
                        v.drag.is_none() && v.drag_button == MouseButton::Left,
                        "失去鼠标捕获后仍在拖动"
                    );
                }
                println!("丢失 MouseUp 后重新入窗清理拖动和按键 OK");
                press(w, cx, p, MouseButton::Left, 1);
                release(w, cx, p, 1);
                ensure!(self.root.read(cx).nav.home, "主页按钮未命中");
                ensure!(
                    !doc(cx, id).visible && doc(cx, id).plan.is_empty(),
                    "回主页遗留纸面计划"
                );
                self.stage = 31;
            }
            31 => {
                ensure!(root.nav.home);
                self.chrome(w, cx)?;

                println!("Alt+Home、Esc、主页按钮、命令面板与 6400% 视口保持 OK");
                let button = MouseButton::Left;
                let before = self.root.read(cx).nav.tabs.clone();
                // 标题栏新增工作区按钮后，固定 x=300 会按到第一个标签的关闭键。
                // 此处两个标签完整可见，按实际标签栏的四分点命中各自中心。
                let bar = self.root.read(cx).strip.bounds();
                let first = f32::from(bar.left() + bar.size.width * 0.25);
                let second = f32::from(bar.left() + bar.size.width * 0.75);
                press(w, cx, point(px(second), px(19.)), button, 1);
                for (x, started) in [(second + 3., false), (first, true)] {
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: point(px(x), px(19.)),
                            pressed_button: Some(button),
                            ..Default::default()
                        }),
                        cx,
                    );
                    ensure!(
                        matches!(self.root.read(cx).drag,Some(Drag::Tab(d)) if d.started==started),
                        "拖动阈值异常"
                    );
                }
                shortcut(w, cx, "escape");
                release(w, cx, point(px(first), px(19.)), 1);
                ensure!(
                    self.root.read(cx).drag.is_none() && self.root.read(cx).nav.tabs == before,
                    "取消拖动未恢复顺序"
                );
                // 等取消后的槽位重新参与命中，再按下原标签；不向上一帧凹槽派发第二次按下。
                w.refresh();
                w.draw(cx).clear(cx);

                w.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: point(px(second), px(19.)),
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                let original = self.root.read(cx).nav.tabs.clone();
                for (x, slot) in [(first, 0), (second, 1)] {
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
                        root.nav.tabs == original
                            && app(cx)
                                .tab_dock
                                .is_some_and(|d| d.insert_index.min(1) == slot)
                            && matches!(root.drag, Some(Drag::Tab(d)) if d.started && !d.detach),
                        "水平重排或插入目标失效：x={x}, before={original:?}, after={:?}, drag={}",
                        root.nav.tabs,
                        matches!(root.drag, Some(Drag::Tab(_)))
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
                    matches!(self.root.read(cx).drag, Some(Drag::Tab(d)) if d.started && d.detach),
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
                self.stage = 120;
            }
            121 => {
                let (moved, meta, v, k, img) = self.transfer.as_ref().unwrap();
                ensure!(
                    id == *moved
                        && s.owner == self.root.entity_id()
                        && Arc::ptr_eq(meta, &s.meta)
                        && app(cx).opens == 2
                        && v.zoom() == s.view.zoom()
                        && Arc::ptr_eq(img, state(cx).cache.lru.get(k).unwrap()),
                    "拖回后 PDF 纹理或会话被替换"
                );
                println!("拖回后复用 6400% PDF 元数据和同一块高清纹理，未重开文件");
                // 恢复原有多窗退出测试的布局。
                self.root
                    .update(cx, |v, cx| v.tear(id, point(px(320.), px(135.)), w, cx));
                self.stage = 122;
            }
            122 => {
                if root.nav.tabs.len() != 1 || cx.windows().len() != 2 {
                    return Ok(false);
                }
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
                let key = canvas::thumbnail(s, s.current(), PaperKey::Original);
                if state(cx).cache.lru.get(&key).is_none() {
                    return Ok(false);
                }
                let s = doc(cx, id);
                // 等所有实际底图进入场景，再核对换档前后的采样和兜底。
                if s.plan
                    .iter()
                    .any(|(k, p)| *p == Priority::VisibleBase && !s.painted.contains(k))
                {
                    return Ok(false);
                }
                // 用同一帧实际可见页和 DPI 计算旧、新底图 BGRA 需求，不混入高清瓦片和驻留旧页。
                let bytes = |fixed: bool| {
                    s.base_edges
                        .iter()
                        .map(|(&page, &edge)| {
                            let base = Layer::Base {
                                long_edge: if fixed { BASE_LONG_EDGE } else { edge },
                            };
                            let region = base.region(s.layout.size(page)).unwrap();
                            u64::from(region.width) * u64::from(region.height) * 4
                        })
                        .sum::<u64>()
                };
                println!(
                    "10% 定位末页，缩略图请求范围 {:?} · 同屏 {} 页底图需求 {} → {} B",
                    s.thumb_range,
                    s.base_edges.len(),
                    bytes(true),
                    bytes(false)
                );
                let page = s.current();
                let eye = s.view.clone();
                let size = s.layout.size(page);
                let expected = base_edge(
                    1.,
                    size.width.max(size.height) * s.dimensions.2,
                    s.base_edges.get(&page).copied(),
                );
                let s = edit(cx, id);
                s.zoom(1.);
                s.jump(page);
                // 同一主线程回合内不可能交还新图，必须仍能画出同页底图。
                draw(w, cx);
                let s = doc(cx, id);
                ensure!(
                    s.base_edges.get(&page) == Some(&expected)
                        && s.painted
                            .iter()
                            .any(|k| k.0.page == page && matches!(k.0.layer, Layer::Base { .. })),
                    "低倍率回到 100% 时底图断档"
                );
                let s = edit(cx, id);
                s.view = eye;
                s.destination = Some(page);
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Fit(false), w, cx);
                    this.act(Cmd::Rotate, w, cx);
                    this.act(Cmd::SetPaper(PaperChoice::Preset(PaperId::Green)), w, cx);
                    this.act(Cmd::Toolbar(BarPolicy::Hidden), w, cx);
                    this.act(Cmd::Hud(BarPolicy::Shown), w, cx);
                    this.act(Cmd::BarsToggle, w, cx);
                });
                self.stage = 6;
            }
            6 => {
                ensure!(
                    root.header(cx) == 36.
                        && root.preferences(cx).bars_collapsed
                        && !root.hud_visible(cx)
                        && root.preferences(cx).hud == BarPolicy::Shown,
                    "F11 应临时收起两栏并保留固定显示的偏好"
                );
                if !s
                    .painted
                    .iter()
                    .any(|k| k.1 != PaperKey::Original && k.0.rotation == Rotation::R90)
                {
                    return Ok(false);
                }
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::BarsToggle, w, cx);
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
                println!("纸面配色、90° 旋转、工具栏策略、隐藏时跳页与右键恢复入口 OK");
                self.stage = 8;
            }
            8 => {
                // 菜单会按文档能力与可用高度重新排列，命中真实按钮而不是猜测行号。
                let path = s.meta.path.clone();
                self.root.update(cx, |v, cx| check_popup(v, &path, w, cx))?;
                // 更多仍是同级父面板，底栏开关可直接进入，不再经过“显示”翻页。
                let probe = self.root.read(cx).probes.clone();
                click(w, cx, probe[MORE].get().center());
                draw(w, cx);
                let position = self.root.read(cx).probes[MENU_HUD].get().center();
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
                    root.chrome.content.bounds().right() - px(42.),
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
                    .theme_ids
                    .iter()
                    .position(|t| t == "matcha-paper")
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
                // 任意长书的页面比例不同，窗口中心可能落在页缝。取实际可见纸面上的空位。
                ensure!(
                    root.pen && root.modal == Modal::None,
                    "手绘未激活或仍有弹层"
                );
                let (x, y) = s
                    .pages(&s.view)
                    .find_map(|page| {
                        let r = canvas::relative(&s.layout, page, &s.view);
                        let left = r.x.max(0.);
                        let top = r.y.max(60.);
                        let right = (r.x + r.width).min(s.dimensions.0);
                        let bottom = (r.y + r.height).min(s.dimensions.1);
                        (right - left > 150. && bottom - top > 60.)
                            .then_some(((left + right) * 0.5 - 32., (top + bottom) * 0.5))
                    })
                    .ok_or_else(|| anyhow::anyhow!("纸面不足以绘制测试笔迹"))?;
                let (ox, oy) = root.local(point(px(0.), px(0.)), cx);
                let p = point(px((x - ox) as f32), px((y - oy) as f32));
                self.ink_origin = p;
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
                let position = self.ink_origin + point(px(64.), px(0.));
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
                check_dot(&self.root, w, cx, true)?;
                shortcut(w, cx, "ctrl-z");
                ensure!(!app(cx).notes.dirty(&path), "撤销至空白后仍显示未保存");
                check_dot(&self.root, w, cx, false)?;
                shortcut(w, cx, "ctrl-y");
                ensure!(app(cx).notes.dirty(&path), "重做后未显示未保存");
                check_dot(&self.root, w, cx, true)?;
                // 先画一笔，不发送抬键就按撤销；迟到的抬键不能重新提交，
                // Ctrl+Shift+Z 必须恢复这笔而不是继续撤掉前一笔。
                press(w, cx, position, MouseButton::Left, 1);
                ensure!(doc(cx, id).draft.is_some(), "没有开始第二笔");
                shortcut(w, cx, "ctrl-z");
                release(w, cx, position, 1);
                let meta = doc(cx, id).meta.clone();
                ensure!(
                    doc(cx, id).draft.is_none() && app(cx).notes.list(&meta).len() == 1,
                    "未抬笔撤销不应波及上一笔或重交草稿"
                );
                shortcut(w, cx, "ctrl-shift-z");
                ensure!(app(cx).notes.list(&meta).len() == 2, "Ctrl+Shift+Z 未重做");
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Undo(false), w, cx));
                ensure!(
                    app(cx).notes.list(&meta).len() == 1,
                    "通用撤销命令未路由到 PDF"
                );
                // Windows 可能在窗口外抬键；回到窗口时只有一个没有按键的移动事件。
                press(w, cx, position, MouseButton::Left, 1);
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                ensure!(
                    doc(cx, id).draft.is_none() && app(cx).notes.list(&meta).len() == 2,
                    "丢失抬键后笔迹未提交"
                );
                // 通过浮条点击橡皮，快速划过两笔；Esc 取消不入栈，同一手势只需一次撤销。
                let root = self.root.read(cx);
                let eraser = point(
                    px(root.chrome.content.x + 295.),
                    px(root.active_top(cx) + 28.),
                );
                click(w, cx, eraser);
                ensure!(self.root.read(cx).pen_style.erasing, "橡皮擦按钮未命中");
                press(w, cx, position, MouseButton::Left, 1);
                shortcut(w, cx, "escape");
                release(w, cx, position, 1);
                ensure!(app(cx).notes.list(&meta).len() == 2, "取消擦除误删笔迹");
                press(
                    w,
                    cx,
                    position - point(px(64.), px(0.)),
                    MouseButton::Left,
                    1,
                );
                release(w, cx, position, 1);
                ensure!(app(cx).notes.list(&meta).is_empty(), "连续擦除漏笔");
                shortcut(w, cx, "ctrl-z");
                ensure!(app(cx).notes.list(&meta).len() == 2, "一次撤销未恢复两笔");
                click(w, cx, eraser);
                ensure!(!self.root.read(cx).pen_style.erasing);
                shortcut(w, cx, "ctrl-z");
                ensure!(app(cx).notes.list(&meta).len() == 1);
                w.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("ctrl-s").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                ensure!(app(cx).notes.busy(), "标注没有进入写回状态");
                shortcut(w, cx, "ctrl-q");
                ensure!(
                    self.root
                        .read(cx)
                        .toast
                        .as_ref()
                        .is_some_and(|t| t.message == annotations::WRITING),
                    "标注写回中应阻止提前退出"
                );
                self.since = Instant::now();
                self.stage = 15;
            }
            15 => {
                if app(cx).notes.dirty(&s.meta.path) {
                    return Ok(false);
                }
                ensure!(app(cx).notes.list(&s.meta).len() == 1, "墨迹撤销/重做失败");
                check_dot(&self.root, w, cx, false)?;
                let saved = annotation::Notebook::load(
                    &doc(cx, id).meta.path.with_file_name("annotations.toml"),
                )?;
                let s = doc(cx, id);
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
                let meta = s.meta.clone();
                shortcut(w, cx, "ctrl-z");
                ensure!(
                    app(cx).notes.list(&meta).is_empty() && app(cx).notes.dirty(&meta.path),
                    "写回后撤销失效"
                );
                shortcut(w, cx, "ctrl-y");
                ensure!(!app(cx).notes.dirty(&meta.path), "重做未回到保存点");
                println!(
                    "墨迹预览、撤销重做、本地回读、热重载与抹茶主题 OK；Ctrl+S 临时副本原子写回 {:.1} ms",
                    self.since.elapsed().as_secs_f64() * 1000.
                );
                let (i, j, _) = app(cx)
                    .mods
                    .catalog
                    .commands(asakoview_plugin::Placement::Palette)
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
                    gpui::EntityInputHandler::replace_text_in_range(this, None, "戏剧", w, cx);
                    assert!(
                        doc(cx, id).search.pending,
                        "输入确认后应自动查找，不需要 Enter"
                    );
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
                ensure!(
                    s.search.offsets.len() == s.search.hits.len() && s.search.previews.is_empty(),
                    "PDF 字符位置与定位框错位，或收起的列表提前提取了摘要"
                );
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
                    root.find_open(cx) && s.search.query == "戏剧" && !s.search.hits.is_empty(),
                    "PDF 划词不应关闭搜索或清除匹配"
                );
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
                let p = self.root.read(cx).probes[MENU_FIND].get().center();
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
                // PDF 不可剪切/粘贴：高亮紧随复制。确认真正进出色板子级，而非关闭整个菜单。
                for key in ["down", "down", "right"] {
                    shortcut(w, cx, key);
                }
                ensure!(self.root.read(cx).menu_depth() == 2, "没有进入高亮色板");
                for key in ["down", "left"] {
                    shortcut(w, cx, key);
                }
                ensure!(self.root.read(cx).menu_depth() == 1);
                draw(w, cx);
                let p = self.root.read(cx).probes[MENU_SAGE].get().center();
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
                    this.act(Cmd::SetPaper(PaperChoice::Original), w, cx);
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
                    (s.dimensions.0 + 12. - root.chrome.pane_host.w as f64).abs() < 1.,
                    "常规轨未预留宽度"
                );
                let p = point(
                    root.chrome.pane_host.bounds().right() - px(6.),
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
                    (s.dimensions.0 + 86. - root.chrome.pane_host.w as f64).abs() < 1.,
                    "缩略轨未预留宽度"
                );
                ensure!(
                    !s.rail_range.is_empty()
                        && s.rail_range.len() <= (s.dimensions.1 / 72.).ceil() as usize + 2
                );
                let p = point(
                    root.chrome.pane_host.bounds().right() - px(30.),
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
                    root.chrome.pane_host.bounds().right() - px(30.),
                    px(root.header(cx) + s.dimensions.1 as f32 * 0.5 - 145.),
                );
                let mid = (s.layout.bounds(s.view.zoom()).height - s.dimensions.1) * 0.5;
                ensure!(s.motion.is_none() && s.view.scroll_y < mid, "拖动未直达");
                let keys = s
                    .rail_range
                    .clone()
                    .map(|i| canvas::thumbnail(s, i, PaperKey::Original))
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
                    (s.dimensions.0 + 268. + 86. - root.chrome.pane_host.w as f64).abs() < 1.,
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
                self.stage = 100;
            }
            // 两轮实际 prepaint；分别比较外框与关闭热区，不用公式推算位置。
            100..=113 => {
                let small = self.stage <= 106;
                let target = if small {
                    size(px(660.), px(470.))
                } else {
                    size(px(1160.), px(850.))
                };
                if w.viewport_size() != target {
                    return Ok(false);
                }
                let actual = [root.probes[SETTINGS].get(), root.probes[CLOSE].get()];
                check_title(root, w)?;
                let trigger = root.probes[VIEW_PATH].get();
                ensure!(
                    trigger.size.width > px(0.) && trigger.right() < target.width,
                    "顶栏视图按钮越界：{trigger:?}"
                );

                let slot = (self.stage - 100) % 7;
                ensure!(
                    actual[0].size == overlays::settings_size(target)
                        && actual[1].size.width > px(0.),
                    "布局测量异常：{actual:?}"
                );
                if slot == 0 {
                    self.geometry = actual;
                    if small {
                        let handle = root.settings_scroll[1].clone();
                        ensure!(handle.max_offset().y > px(0.), "正文没有可用滚动范围");
                        let b = handle.bounds();
                        let wheel = |delta, w: &mut Window, cx: &mut App| {
                            w.dispatch_event(
                                PlatformInput::Scroll(ScrollEvent {
                                    position: b.center(),
                                    delta,
                                    ..Default::default()
                                }),
                                cx,
                            );
                        };
                        wheel(ScrollDelta::Pixels(point(px(0.), px(-19.))), w, cx);
                        ensure!(
                            handle.offset().y == px(-19.),
                            "像素滚动不为 1:1：{:?}",
                            handle.offset()
                        );
                        wheel(ScrollDelta::Lines(point(0., -2.)), w, cx);
                        ensure!(
                            self.root.read(cx).scroll_motion.is_some()
                                && handle.offset().y == px(-19.),
                            "行滚动被重复消费"
                        );
                        let p = point(b.right() - px(8.), b.bottom() - px(10.));
                        press(w, cx, p, MouseButton::Left, 1);
                        ensure!(
                            matches!(self.root.read(cx).drag, Some(Drag::Scroll(_)))
                                && handle.offset().y == -handle.max_offset().y,
                            "轨道跳转失败"
                        );
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: point(p.x, b.top()),
                                pressed_button: Some(MouseButton::Left),
                                ..Default::default()
                            }),
                            cx,
                        );
                        release(w, cx, point(p.x, b.top()), 1);
                        ensure!(handle.offset().y == px(0.), "滚动条没有拖回顶部");
                        wheel(ScrollDelta::Pixels(point(px(0.), px(-45.))), w, cx);
                        println!("设置滚轮阻尼、像素 1:1、轨道跳转和抓取拖动 OK");
                    }
                } else {
                    ensure!(
                        actual == self.geometry,
                        "切页偏移：{actual:?} != {:?}",
                        self.geometry
                    );
                    ensure!(
                        root.settings_scroll[0].offset().y == px(0.)
                            && root.settings_scroll[3].offset().y == px(0.)
                            && root.settings_scroll[2].offset().y == px(0.),
                        "页签串用滚动位置"
                    );
                }
                let root = self.root.read(cx);
                if slot == 6 {
                    if small {
                        ensure!(
                            root.settings_scroll[1].offset().y == px(-45.),
                            "页签滚动位置丢失"
                        );
                    }
                    println!("视口 {target:?} 设置/关闭热区 {actual:?}，六页签偏差 0px");
                    root.settings_scroll[1].set_offset(point(px(0.), px(0.)));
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
                    if slot == 5 && !small {
                        self.root.update(cx, |v, cx| {
                            v.act(Cmd::PickFont(font_index::Role::Mono), w, cx)
                        });
                        self.stage = 114;
                        return Ok(false);
                    }
                    let cmd = [
                        Cmd::System,
                        Cmd::Mods,
                        Cmd::Associations,
                        Cmd::About,
                        Cmd::Appearance,
                        Cmd::Reading,
                    ][slot];
                    self.root.update(cx, |this, cx| this.act(cmd, w, cx));
                }
                self.stage = if self.stage == 113 {
                    63
                } else {
                    self.stage + 1
                };
            }
            114 => {
                if !matches!(app(cx).font_index, font_index::Index::Ready(_)) {
                    return Ok(false);
                }
                ensure!(
                    root.fonts_scroll.max_offset().y > px(0.),
                    "字体列表无滚动范围"
                );
                self.root.update(cx, |v, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(v, None, "consolas", w, cx)
                });
                self.stage = 115;
            }
            115 => {
                ensure!(
                    root.fonts_scroll.max_offset().y == px(0.),
                    "字体筛选后滚动条未消失"
                );
                let position = root.fonts_scroll.bounds().origin + point(px(84.), px(20.));
                click(w, cx, position);
                ensure!(
                    self.root.read(cx).font_picker.is_none()
                        && app(cx)
                            .config
                            .fonts
                            .mono_font
                            .eq_ignore_ascii_case("Consolas"),
                    "真实字体行点击未生效"
                );
                self.root.update(cx, |v, cx| {
                    v.act(Cmd::ResetFont(font_index::Role::Mono), w, cx);
                    v.act(Cmd::Reading, w, cx);
                });
                ensure!(app(cx).config.fonts.mono_font.is_empty());
                println!("后台字体枚举、筛选、点击与恢复默认 OK");
                self.stage = 113;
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
                // 先用常显模式检查真实收起热区；再验证默认模式开关和翻页唤回。
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Hud(BarPolicy::Shown), w, cx);
                    this.act(Cmd::Jump(20), w, cx);
                });
                self.stage = 72;
            }
            72 => {
                if root.hud_state.opacity() != 1. || s.motion.is_some() {
                    return Ok(false);
                }
                let p = root.probes[COLLAPSE].get().center();
                hover(w, cx, p);
                click(w, cx, p);
                ensure!(
                    self.root.read(cx).hud_folded(id) && app(cx).config.hud == BarPolicy::Shown,
                    "收起键未命中或写坏策略"
                );
                hover(w, cx, point(px(100.), px(140.)));
                shortcut(w, cx, "pagedown");
                self.stage = 73;
            }
            73 => {
                if root.hud_state.opacity() != 0. || s.motion.is_some() {
                    return Ok(false);
                }
                ensure!(root.hud_folded(id) && s.current() == 21, "翻页打破手动收起");
                let b = root.chrome.content.bounds();
                hover(w, cx, point(b.left() + px(1.), b.bottom() - px(2.)));
                self.stage = 74;
            }
            74 => {
                let arrow = root.probes[EXPAND_HUD].get();
                if arrow.size.width < px(60.) {
                    return Ok(false);
                }
                ensure!(
                    root.hud_folded(id) && root.hud_state.opacity() == 0.,
                    "重入误弹整栏"
                );
                let p = point(
                    arrow.center().x,
                    root.chrome.content.bounds().bottom() - px(26.),
                );
                hover(w, cx, p);
                click(w, cx, p);
                ensure!(!self.root.read(cx).hud_folded(id));
                self.stage = 75;
            }
            75 => {
                if root.hud_state.opacity() != 1. {
                    return Ok(false);
                }
                ensure!(
                    !app(cx).config.show_hud_on_page_change,
                    "翻页唤醒应默认关闭"
                );
                self.root
                    .update(cx, |this, cx| this.act(Cmd::Hud(BarPolicy::Default), w, cx));
                hover(w, cx, point(px(100.), px(140.)));
                shortcut(w, cx, "pagedown");
                self.since = Instant::now();
                self.stage = 76;
            }
            76 => {
                if s.motion.is_some() || self.since.elapsed() < Duration::from_millis(240) {
                    return Ok(false);
                }
                ensure!(
                    s.current() == 22
                        && root.hud_state.opacity() == 0.
                        && app(cx).config.hud == BarPolicy::Default,
                    "离区后未及时退场或默认翻页误弹"
                );
                self.root
                    .update(cx, |this, cx| this.act(Cmd::AutoHud, w, cx));
                shortcut(w, cx, "pagedown");
                self.stage = 77;
            }
            77 => {
                if s.motion.is_some() || root.hud_state.opacity() != 1. {
                    return Ok(false);
                }
                ensure!(
                    s.current() == 23 && !root.hud_folded(id),
                    "翻页未唤回默认底栏"
                );
                self.root
                    .update(cx, |this, cx| this.act(Cmd::AutoHud, w, cx));
                println!("开书静默、持续收起、箭头展开、离区退场和翻页开关 OK");
                self.tool(VIEW_PATH, w, cx)?;
                self.stage = 78;
            }
            78..=82 => {
                ensure!(root.modal == Modal::ViewMenu, "未打开视图菜单");
                if root.ui.overlay.value() != 1. {
                    return Ok(false);
                }
                let i = [FIT_WIDTH, ACTUAL, DOUBLE, RTL, PAGED][self.stage - 78];
                let bounds = root.probes[i].get();
                ensure!(
                    bounds.size.width > px(0.) && bounds.bottom() < w.viewport_size().height,
                    "菜单项越界 {bounds:?}"
                );
                click(w, cx, bounds.center());
                let s = doc(cx, id);
                match i {
                    FIT_WIDTH => {
                        ensure!(
                            s.fitted == Some(true)
                                && (s
                                    .layout
                                    .row_bounds(s.layout.row_of(s.current()), s.view.zoom())
                                    .width
                                    - s.dimensions.0
                                    + 32.)
                                    .abs()
                                    < 2.,
                            "适宽未生效"
                        );
                    }
                    ACTUAL => ensure!(s.view.zoom() == 1. && s.fitted.is_none(), "实际大小未生效"),
                    DOUBLE => ensure!(
                        s.layout.spread_range(s.current()) == (22..24),
                        "切换双页丢失当前页"
                    ),
                    RTL => ensure!(
                        s.layout.page_rect(22, 1.).x > s.layout.page_rect(23, 1.).x,
                        "左右顺序未反转"
                    ),
                    PAGED => ensure!(s.paged.is_some(), "切页模式未生效"),
                    _ => unreachable!(),
                }
                self.stage = match i {
                    FIT_WIDTH => 83,
                    ACTUAL => 84,
                    PAGED => 85,
                    _ => self.stage + 1,
                };
            }
            83 | 84 => {
                if s.motion.is_some() {
                    return Ok(false);
                }
                self.tool(VIEW_PATH, w, cx)?;
                self.stage = if self.stage == 83 { 79 } else { 80 };
            }
            85 => {
                shortcut(w, cx, "escape");
                shortcut(w, cx, "ctrl-2");
                self.stage = 86;
            }
            86 => {
                if s.motion.is_some() {
                    return Ok(false);
                }
                ensure!(s.pages(&s.view) == (22..24));
                shortcut(w, cx, "pagedown");
                ensure!(doc(cx, id).pages(&doc(cx, id).view) == (24..26));
                shortcut(w, cx, "right");
                ensure!(
                    doc(cx, id).pages(&doc(cx, id).view) == (22..24),
                    "右翻书方向错误"
                );
                shortcut(w, cx, "down");
                ensure!(
                    doc(cx, id).pages(&doc(cx, id).view) == (24..26),
                    "方向键未切组"
                );
                self.stage = 87;
            }
            87 => {
                if s.motion.is_some() || s.painted.is_empty() {
                    return Ok(false);
                }
                ensure!(
                    s.painted.iter().all(|k| (24..26).contains(&k.0.page)),
                    "切页模式混入邻页"
                );
                let z = s.view.zoom();
                shortcut(w, cx, "ctrl-=");
                ensure!(
                    (doc(cx, id).view.zoom() - z * 1.25).abs() < 1e-6,
                    "Ctrl+= 未放大"
                );
                shortcut(w, cx, "ctrl--");
                ensure!((doc(cx, id).view.zoom() - z).abs() < 1e-6, "Ctrl+- 未缩小");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Minimap, w, cx);
                    this.act(Cmd::Hud(BarPolicy::Shown), w, cx);
                });
                // 268 侧栏 + 306 纸面 + 86 缩略图轨 + 38 扩展栏。按纸面宽度判定，
                // 避免取到动画中途的探针；缩放工具让位给锁和收起两枚固定尾键。
                w.resize(size(px(698.), px(470.)));
                self.stage = 88;
            }
            88 => {
                if root.chrome.content.w != 306.
                    || root.sidebar_width() != 268.
                    || root.rail_width() != 86.
                    || root.hud_state.opacity() != 1.
                {
                    return Ok(false);
                }
                let collapse = root.probes[COLLAPSE].get();
                ensure!(
                    collapse.size.width > px(20.)
                        && collapse.right() <= root.chrome.content.bounds().right()
                        && collapse.left() > root.chrome.content.bounds().left(),
                    "窄窗收起键越界 {collapse:?}"
                );
                // 真实命中当前页及总页数。连续两个滚动包不等过渡结束，仍从目标组累计。
                let number = root.probes[HUD_COUNTER].get();
                let current = point(number.left() + px(10.), number.center().y);
                let total = point(number.right() - px(10.), number.center().y);
                scroll_at(w, cx, current, false, 1.);
                ensure!(doc(cx, id).current() == 22, "双页当前页未向前翻一组");
                scroll_at(w, cx, total, false, 1.);
                ensure!(doc(cx, id).current() == 20, "总页数未向前翻一组");
                scroll_at(w, cx, total, false, -2.);
                ensure!(doc(cx, id).current() == 24, "滚轮合并包未回到原组");
                click(w, cx, current);
                scroll_at(w, cx, total, false, 1.);
                ensure!(
                    self.root.read(cx).modal == Modal::Page && doc(cx, id).current() == 24,
                    "跳页输入期间不应执行滚轮翻页"
                );
                shortcut(w, cx, "escape");
                println!("PDF 页码滚轮 · 窄窗、双页、连续及合并滚动和输入框保护通过");
                self.stage = 188;
            }
            188 => {
                // 跳页框关闭后等翻页及底栏动画收尾，按最终命中树点击收起键。
                ensure!(root.modal == Modal::None, "Esc 未关闭跳页框");
                if s.motion.is_some()
                    || root.hud_state.opacity() != 1.
                    || root.ui.overlay.value() > 0.
                {
                    return Ok(false);
                }
                let collapse = root.probes[COLLAPSE].get();
                hover(w, cx, collapse.center());
                click(w, cx, collapse.center());
                let after = self.root.read(cx);
                ensure!(
                    after.hud_folded(id),
                    "未收起底栏：{collapse:?}，弹层 {:?}，提示 {:?}，内容 {:?}",
                    after.modal,
                    after.toast.as_ref().map(|t| &t.message),
                    after.chrome.content.bounds()
                );
                shortcut(w, cx, "ctrl-g");
                ensure!(
                    self.root.read(cx).hud_folded(id)
                        && self
                            .root
                            .read(cx)
                            .editing_page(id, book_position::Host::Float)
                );
                shortcut(w, cx, "escape");
                draw(w, cx);
                let counter = self.root.read(cx).probes[TOOLBAR_COUNTER].get();
                ensure!(
                    counter.size.width > px(30.)
                        && counter.bottom() <= px(self.root.read(cx).header(cx))
                );
                hover(w, cx, counter.center());
                click(w, cx, counter.center());
                ensure!(
                    self.root
                        .read(cx)
                        .editing_page(id, book_position::Host::Toolbar)
                );
                shortcut(w, cx, "escape");
                scroll_at(w, cx, counter.center(), false, 1.);
                ensure!(doc(cx, id).current() == 22 && self.root.read(cx).hud_folded(id));
                self.tool(VIEW_PATH, w, cx)?;
                self.stage = 89;
            }
            89 => {
                ensure!(root.modal == Modal::ViewMenu);
                if root.ui.overlay.value() != 1. {
                    return Ok(false);
                }
                ensure!(root.probes[PAGED].get().bottom() < px(470.));
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Cancel, w, cx);
                    this.act(Cmd::Side, w, cx);
                    this.act(Cmd::Minimap, w, cx);
                });
                w.resize(size(px(1160.), px(850.)));
                self.stage = 90;
            }
            90 => {
                if w.viewport_size() != size(px(1160.), px(850.))
                    || root.sidebar_width() != 0.
                    || root.rail_width() != 12.
                {
                    return Ok(false);
                }
                println!(
                    "视图下拉、适宽、100%、双页顺序、切页、画布隔离、缩放键、306px 胶囊、收起后 Ctrl+G 浮框与顶栏翻页 OK"
                );
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Layout(PageLayoutMode::Single), w, cx);
                    this.act(Cmd::Order(SpreadOrder::LeftToRight), w, cx);
                    this.act(Cmd::Scroll(ScrollMode::Continuous), w, cx);
                    this.act(Cmd::Hud(BarPolicy::Hidden), w, cx);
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
                    AppState::remember_soon(id, cx);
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
                // 两份独立 PDF 使用各自的布局，调整分隔线只改变可用宽度。
                let peer = *root.nav.tabs.iter().find(|&&i| i != id).unwrap();
                TextureCache::resize(128, w, cx);
                shortcut(w, cx, "ctrl-\\");
                draw(w, cx);
                ensure!(
                    self.root
                        .read(cx)
                        .split
                        .as_ref()
                        .is_some_and(|s| s.visible_ids().eq([peer, id]))
                );
                // 切换轴只重排宿主矩形，不能销毁两份独立视口。按 pane_host 实测中心抓分隔线。
                shortcut(w, cx, "ctrl-shift-,");
                draw(w, cx);
                ensure!(
                    self.root
                        .read(cx)
                        .split
                        .as_ref()
                        .is_some_and(|s| s.visible_ids().eq([peer, id]))
                );
                let host = self.root.read(cx).chrome.pane_host.bounds();
                let mid = host.center();
                let dest = point(host.left() + host.size.width * 0.62, mid.y);
                hover(w, cx, mid);
                press(w, cx, mid, MouseButton::Left, 1);
                drag_tab(w, cx, dest);
                release(w, cx, dest, 1);
                draw(w, cx);
                ensure!(
                    doc(cx, peer).dimensions.0 > doc(cx, id).dimensions.0,
                    "两份 PDF 没有各自调整宽度"
                );
                shortcut(w, cx, "ctrl-shift-,");
                draw(w, cx);
                ensure!(
                    self.root.read(cx).nav.active == Some(id)
                        && self
                            .root
                            .read(cx)
                            .split
                            .as_ref()
                            .is_some_and(|s| s.visible_ids().eq([peer, id]))
                );
                self.stage = 123;
            }
            123 => {
                // 两栏同书，两套视口。真实等候所有可见瓦片，并核对共享键只有一张工单。
                let peer = *root.nav.tabs.iter().find(|&&i| i != id).unwrap();
                let panes = [s, doc(cx, peer)];
                let mut visible = HashSet::new();
                let mut total = 0;
                let mut ready = true;
                for pane in panes {
                    // 拖动分栏后，暂用的倍率档可能已画满，但精确像素帧还在等待落定。
                    // 只有两个视口都交付最终倍率，才开始统计静止的连续 12 帧。
                    let z = pane.view.zoom();
                    if (0.5..=4.).contains(&z) {
                        ready &= pane.raster_target.levels().last()
                            == Some(Level::device(z * pane.dimensions.2));
                    }
                    for &(key, p) in &pane.plan {
                        if !matches!(p, Priority::VisibleBase | Priority::VisibleTile) {
                            continue;
                        }
                        total += 1;
                        visible.insert(key);
                        ensure!(
                            panes.iter().filter(|s| s.pending(&key).is_some()).count() <= 1,
                            "同页重复派工"
                        );
                        ready &= pane.painted.contains(&key);
                    }
                }
                if total == 0 || !ready || panes.iter().any(|s| s.motion.is_some()) {
                    return Ok(false);
                }
                let path = s.meta.path.clone();
                let other = self.transfer.as_ref().unwrap().1.path.clone();
                let missing = path.with_file_name("missing.pdf");
                let bytes = app(cx).cache.lru.used();
                ensure!(bytes <= 128 << 20);
                for _ in 0..12 {
                    draw(w, cx);
                    for i in [id, peer] {
                        let s = doc(cx, i);
                        ensure!(
                            s.plan
                                .iter()
                                .filter(|(_, p)| matches!(
                                    p,
                                    Priority::VisibleBase | Priority::VisibleTile
                                ))
                                .all(|(k, _)| s.painted.contains(k) && s.pending(k).is_none()),
                            "静止分栏反复补图：{:?}，倍率 {}，物理档 {:?}",
                            s.plan.iter().find(|(k, p)| matches!(
                                p,
                                Priority::VisibleBase | Priority::VisibleTile
                            ) && (!s.painted.contains(k)
                                || s.pending(k).is_some())),
                            s.view.zoom(),
                            s.raster_target.levels().collect::<Vec<_>>()
                        );
                    }
                }
                println!(
                    "128 MiB 双栏可见需求 {total} 项 → {} 个独立键，缓存 {bytes} B，连续 12 帧无可见补图",
                    visible.len()
                );
                TextureCache::resize(256, w, cx);
                shortcut(w, cx, "ctrl-\\");
                draw(w, cx);
                ensure!(
                    self.root.read(cx).split.is_none() && self.root.read(cx).nav.active == Some(id)
                );
                println!("双 PDF 并排、分隔线调宽、返回原标签通过");
                self.root.update(cx, |this, cx| {
                    this.act(Cmd::Prefer(Preference::Position), w, cx);
                    this.act(Cmd::Prefer(Preference::OpenWindow(true)), w, cx);
                    state(cx).config.keep_open_files = true;
                    // 与前两签同路径，缺失项也位于组内。检查按原 ordinal 归组而不是按路径匹配。
                    state(cx).config.store_snapshot(config::LastSession {
                        files: vec![missing, path, other],
                        active: 1,
                        groups: vec![config::SavedRun {
                            first: 0,
                            len: 3,
                            title: "恢复组".into(),
                            collapsed: true,
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                    let session = app(cx).config.startup(vec![]);
                    let mut slots = tabbar::model::Restore::default();
                    slots.runs = session.groups;
                    this.load_batch(
                        session.files,
                        Some(session.active),
                        tree::OpenAt::Normal,
                        slots,
                        w,
                        cx,
                    );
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
                let path = s.meta.path.clone();
                let snapshot = root.session_snapshot(true, cx);
                state(cx).record_windows(vec![snapshot], true);
                let session = &app(cx).config.last_session;
                ensure!(
                    session.active == 2
                        && session.windows.len() == 1
                        && session.groups.len() == 1
                        && session.groups[0].first == 2
                        && session.groups[0].len == 2
                        && session.groups[0].collapsed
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
                    "Ctrl+F、系统与数据、标签/独立窗分流、旋转与行内偏移续读、会话顺序与无效路径跳过 OK"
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
        config.close_to_tray
            && session.files.len() == 6
            && session.active == 5
            && session.windows.iter().map(|w| w.len).eq([4, 1, 1])
            && session.groups.len() == 1
            && session.groups[0].title == "恢复组"
            && session.groups[0].first == 2
            && session.groups[0].len == 2
            && session.groups[0].collapsed,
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
    println!("Ctrl+Q 三窗退出，6 个标签、分组、窗口段、顺序与活动项已从隔离 settings.toml 回读");
    Ok(())
}

/// 与历史 PDF 验收各走独立入口，所有保存操作都落在 main 准备的临时副本。
/// 直接调用生产 IME 实体，避免依赖开发机安装哪一种拼音输入法。
pub fn text_run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let handle = w.window_handle();
    let root = cx.entity();
    let mut check = TextCheck {
        root,
        start: Instant::now(),
        stage: 0,
        frames: vec![],
        page: 0,
    };
    cx.spawn(async move |_, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(5))
                .await;
            if check.stage == 27 {
                if let Err(e) = cx.update(|cx| dock_back(handle, cx)) {
                    eprintln!("文本拖回失败：{e:#}");
                    cx.update(|cx| cx.quit());
                    break;
                }
                check.stage = 28;
            }
            match handle.update(cx, |_, w, cx| check.step(w, cx)) {
                Ok(Ok(false)) => continue,
                Ok(Ok(true)) => ok.set(true),
                other => eprintln!("文本冒烟失败，阶段 {}：{other:?}", check.stage),
            }
            cx.update(|cx| cx.quit());
            break;
        }
    })
    .detach();
}

struct TextCheck {
    root: Entity<WorkspaceWindow>,
    start: Instant,
    stage: usize,
    frames: Vec<f64>,
    page: usize,
}
impl TextCheck {
    fn step(&mut self, w: &mut Window, cx: &mut App) -> anyhow::Result<bool> {
        use anyhow::ensure;
        use gpui::EntityInputHandler;
        ensure!(
            self.start.elapsed() < Duration::from_secs(30),
            "阶段 {} 超时",
            self.stage
        );
        let frame = Instant::now();
        w.refresh();
        w.draw(cx).clear(cx);
        let scene = frame.elapsed().as_secs_f64() * 1000.;
        let root = &self.root;
        let v = root.read(cx);
        if v.loading > 0 {
            return Ok(false);
        }
        ensure!(v.message.is_none(), "打开失败：{:?}", v.message);
        let id = v.nav.active.unwrap();
        let entry = tab(cx, id);
        if self.stage >= 60 {
            return text_view::smoke::step(&mut self.stage, root, id, w, cx);
        }
        match self.stage {
            0 => {
                ensure!(v.nav.tabs.len() == 5, "请提供一份 Markdown 长文和一本 PDF");
                let other = tab(cx, v.nav.tabs[3]).text().unwrap();
                let s = entry.text().unwrap();
                ensure!(Rc::ptr_eq(&s.file, &other.file) && !s.flow.geometry.borrow().is_empty());
                let p = s.flow.geometry.borrow()[0].origin + point(px(15.), px(15.));
                println!(
                    "长文、PDF、JSON、两份共享样本首屏 {:.1} ms",
                    self.start.elapsed().as_secs_f64() * 1000.
                );
                let task = s
                    .flow
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| h.line.text.as_ref() == "标出天窗位置")
                    .map(|h| h.origin + point(px(-18.), h.height * 0.5));
                {
                    let task = task.ok_or_else(|| anyhow::anyhow!("未绘制样例中的任务框"))?;
                    let file = s.file.clone();
                    click(w, cx, task);
                    ensure!(
                        file.borrow().buf.text().contains("[x] 标出天窗位置"),
                        "任务框未修改正文"
                    );
                    shortcut(w, cx, "ctrl-z");
                    ensure!(!file.borrow().buf.is_dirty(), "任务框无法撤销");
                }
                // 按下后跨过段落才松手，不应先展开语法导致拖选目标偏移。
                let body = tab(cx, id)
                    .flow()
                    .unwrap()
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| h.line.text.starts_with("建筑的尺度"))
                    .map(|h| h.origin + point(px(64.), h.height * 0.5))
                    .unwrap();
                press(w, cx, p, MouseButton::Left, 1);
                w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: body,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                release(w, cx, body, 1);
                let dragged = tab(cx, id).text().unwrap();
                ensure!(
                    dragged.editable() && dragged.selected().contains("\n\n建筑"),
                    "跨段拖选未保留可替换的选区"
                );
                let file = dragged.file.clone();
                let selection = dragged.flow.range();
                let mut expected = file.borrow().buf.text().to_owned();
                expected.replace_range(selection, "");
                shortcut(w, cx, "backspace");
                ensure!(file.borrow().buf.text() == expected, "跨段退格只应删除选区");
                shortcut(w, cx, "ctrl-z");
                w.refresh();
                w.draw(cx).clear(cx);
                // 标题标尺可调；比较同一个标题激活前后的真实坐标与高度，不绑定旧主题的 47px。
                let original = {
                    let hits = tab(cx, id).flow().unwrap().geometry.borrow();
                    (hits[0].origin, hits[0].height)
                };
                click(w, cx, p);
                w.refresh();
                w.draw(cx).clear(cx);
                let title = tab(cx, id)
                    .flow()
                    .unwrap()
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| h.line.text.starts_with("光与空间"))
                    .map(|h| (h.origin, h.height));
                ensure!(
                    title == Some(original),
                    "激活标题时位置或字号变化：{original:?} → {title:?}"
                );
                shortcut(w, cx, "down");
                w.refresh();
                w.draw(cx).clear(cx);
                let gap = tab(cx, id).flow().unwrap();
                ensure!(
                    gap.caret(gap.head).is_some()
                        && gap.head == file.borrow().buf.line_start(1).unwrap()
                );
                let y = gap.caret(gap.head).unwrap().top();
                // 不能只检查字符串里有 LF，必须看到每次 Enter 后插入点实际下移。
                for i in 1..=4 {
                    shortcut(w, cx, "enter");
                    w.refresh();
                    w.draw(cx).clear(cx);
                    let flow = tab(cx, id).flow().unwrap();
                    ensure!(
                        flow.caret(flow.head)
                            .is_some_and(|c| c.top() >= y + px(16. * i as f32)),
                        "空行第 {i} 次回车后光标未移动"
                    );
                }
                for _ in 0..4 {
                    shortcut(w, cx, "ctrl-z");
                }
                w.refresh();
                w.draw(cx).clear(cx);
                shortcut(w, cx, "down");
                w.refresh();
                w.draw(cx).clear(cx);
                let s = tab(cx, id).text().unwrap();
                ensure!(
                    s.mode == ViewMode::Reading
                        && s.inline.as_ref().is_some_and(|i| i.index == 2)
                        && s.flow
                            .geometry
                            .borrow()
                            .iter()
                            .any(|h| h.height == px((s.flow.metrics.1 * 1.61).ceil())
                                && h.line.text.contains("身体")
                                && !h.line.text.contains("**身体**")),
                    "下移没有保留段落层级或默认隐藏语法"
                );
                let target = text_view::formatting::Target::capture(id, cx).unwrap();
                root.update(cx, |v, cx| {
                    v.format_markdown(target, text_view::formatting::Choice::Syntax, w, cx)
                });
                draw(w, cx);
                ensure!(
                    tab(cx, id)
                        .flow()
                        .unwrap()
                        .geometry
                        .borrow()
                        .iter()
                        .any(|h| h.line.text.contains("**身体**")),
                    "显示标记没有展开语法符号"
                );
                root.update(cx, |v, cx| {
                    v.format_markdown(target, text_view::formatting::Choice::Syntax, w, cx)
                });
                draw(w, cx);
                shortcut(w, cx, "up");
                w.refresh();
                w.draw(cx).clear(cx);
                shortcut(w, cx, "up");
                ensure!(
                    tab(cx, id)
                        .text()
                        .unwrap()
                        .inline
                        .as_ref()
                        .is_some_and(|i| i.index == 0),
                    "未返回标题"
                );
                shortcut(w, cx, "escape");
                ensure!(!tab(cx, id).text().unwrap().editable());
                w.refresh();
                w.draw(cx).clear(cx);
                let cell = tab(cx, id)
                    .flow()
                    .unwrap()
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| h.line.text == "回廊")
                    .map(|h| h.origin + point(px(6.), px(8.)))
                    .unwrap();
                click(w, cx, cell);
                w.refresh();
                w.draw(cx).clear(cx);
                ensure!(
                    tab(cx, id)
                        .text()
                        .unwrap()
                        .inline
                        .as_ref()
                        .is_some_and(|i| i.index == 8)
                );
                ensure!(
                    tab(cx, id)
                        .flow()
                        .unwrap()
                        .geometry
                        .borrow()
                        .iter()
                        .any(|h| h.line.text == "回廊")
                );
                shortcut(w, cx, "escape");
                click(w, cx, p);
            }
            1 => {
                let s = entry.text().unwrap();
                ensure!(s.inline.is_some(), "点击标题未进入块编辑");
                if !s.file.borrow().buf.text().contains("增补题记") {
                    let input = v.text_input.clone();
                    input.update(cx, |input, cx| {
                        input.replace_text_in_range(None, "增补题记", w, cx)
                    });
                    ensure!(
                        tab(cx, id)
                            .text()
                            .unwrap()
                            .file
                            .borrow()
                            .buf
                            .text()
                            .contains("增补题记")
                    );
                    return Ok(false);
                }
                if !s.file.borrow().fresh() {
                    return Ok(false);
                }
                let expected = s.file.borrow().buf.text().find("建筑的尺度").unwrap();
                let p = s
                    .flow
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| h.line.text.starts_with("建筑的尺度"))
                    .map(|h| h.origin + point(px(2.), h.height * 0.5))
                    .ok_or_else(|| anyhow::anyhow!("标题编辑时相邻段落消失"))?;
                click(w, cx, p);
                let after = tab(cx, id).text().unwrap();
                ensure!(
                    after
                        .inline
                        .as_ref()
                        .is_some_and(|i| i.range.start == expected)
                        && after.flow.head == expected,
                    "插入汉字后段落点击位置偏移"
                );
                shortcut(w, cx, "escape");
                shortcut(w, cx, "ctrl-e");
                w.resize(size(px(660.), px(470.)));
            }
            2 => {
                let input = v.text_input.clone();
                let s = entry.text().unwrap();
                ensure!(s.mode == ViewMode::Source);
                let file = s.file.clone();
                let n = file.borrow().buf.text().len();
                let (row_start, row_end) = {
                    let geometry = s.flow.geometry.clone();
                    let g = geometry.borrow();
                    let h = g
                        .iter()
                        .find(|h| !h.line.wrap_boundaries.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("窄窗未折行"))?;
                    let boundary = h.line.wrap_boundaries[0];
                    let at = h.start
                        + h.line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                            .index;
                    let units = file.borrow().buf.byte_to_utf16(at);
                    let caret = input
                        .update(cx, |input, cx| {
                            input.bounds_for_range(units..units, Default::default(), w, cx)
                        })
                        .unwrap();
                    ensure!(caret.top() == h.origin.y + h.height, "IME 候选框未对齐续行");
                    (h.start, h.start + h.line.len())
                };
                ensure!(row_end > row_start);
                shortcut(w, cx, "ctrl-end");
                w.resize(size(px(1160.), px(850.)));
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "zh", Some(2..2), w, cx);
                    input.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
                    input.replace_text_in_range(None, "中😀", w, cx);
                });
                ensure!(file.borrow().buf.text().ends_with("中😀"));
                check_dot(root, w, cx, true)?;
                let close =
                    root.read(cx).probes[ACTIVE_DOT].get().center() + point(px(20.), px(0.));
                hover(w, cx, close);
                check_dot(root, w, cx, true)?;
                ensure!(
                    root.read(cx).probes[INACTIVE_DOT].get().size == size(px(7.), px(7.)),
                    "共享文件非活动标签脏点消失"
                );
                shortcut(w, cx, "ctrl-z");
                ensure!(file.borrow().buf.text().len() == n, "合成未合并撤销");
                // 此时仍有上一阶段的标题修改；再撤销一次才回到存盘点。
                check_dot(root, w, cx, true)?;
                shortcut(w, cx, "ctrl-z");
                ensure!(!file.borrow().buf.is_dirty());
                check_dot(root, w, cx, false)?;
                shortcut(w, cx, "ctrl-y");
                shortcut(w, cx, "ctrl-y");
                shortcut(w, cx, "enter");
                input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, "第二行", w, cx)
                });
                shortcut(w, cx, "ctrl-w");
                ensure!(root.read(cx).closing.is_none() && root.read(cx).nav.tabs.len() == 4);
                shortcut(w, cx, "ctrl-w");
                ensure!(root.read(cx).closing.is_some(), "最后视图未确认");
            }
            3 => {
                // 用破损 UTF-8 BOM 样本的实际解码标志验证覆盖保护。
                let file = entry.text().unwrap().file.clone();
                let original = std::fs::read(entry.path().unwrap())?;
                shortcut(w, cx, "escape");
                file.borrow_mut().format.lossy =
                    asakoview_text::decode(b"\xef\xbb\xbf\xff")?.format.lossy;
                shortcut(w, cx, "ctrl-s");
                ensure!(
                    file.borrow().buf.is_dirty()
                        && !file.borrow().saving
                        && original == std::fs::read(file.borrow().path.as_ref().unwrap())?
                );
                file.borrow_mut().format.lossy = false;
                shortcut(w, cx, "ctrl-s");
            }
            4 => {
                let s = entry.text().unwrap();
                if s.file.borrow().saving {
                    return Ok(false);
                }
                ensure!(
                    !s.file.borrow().buf.is_dirty()
                        && std::fs::read_to_string(entry.path().unwrap())?
                            .ends_with("中😀\n第二行")
                );
                println!(
                    "原位编辑、上下漫游、表格命中、中文组合串、UTF-16、多行编辑、共享撤销、关闭取消与原子保存 OK"
                );
                check_dot(root, w, cx, false)?;
                let anchor = root.read(cx).encoding_anchor.get();
                click(w, cx, anchor.center() - point(px(10.), px(0.)));
                ensure!(
                    root.read(cx).modal == Modal::EncodingMenu(EncodingMode::Convert),
                    "HUD 编码入口未打开"
                );
                self.stage = 20;
                return Ok(false);
            }
            20 => {
                let file = entry.text().unwrap().file.clone();
                let p = v.probes[CRLF].get().center();
                click(w, cx, p);
                ensure!(
                    file.borrow().format.line_ending == asakoview_text::LineEnding::CrLf
                        && file.borrow().is_dirty()
                );
                check_dot(root, w, cx, true)?;
                let p = root.read(cx).probes[UTF16].get().center();
                click(w, cx, p);
                ensure!(file.borrow().format.encoding == asakoview_text::TextEncoding::Utf16Be);
                check_dot(root, w, cx, true)?;
                shortcut(w, cx, "ctrl-w");
                ensure!(root.read(cx).closing.is_some(), "仅格式变化没有退出保护");
                shortcut(w, cx, "escape");
                shortcut(w, cx, "ctrl-s");
            }
            21 => {
                let file = entry.text().unwrap().file.clone();
                if file.borrow().saving {
                    return Ok(false);
                }
                let path = entry.path().unwrap();
                let doc = asakoview_text::load(&path)?;
                ensure!(
                    !file.borrow().is_dirty()
                        && doc.format == file.borrow().format
                        && doc.text == file.borrow().buf.text()
                );
                check_dot(root, w, cx, false)?;
                println!("长标题活动/非活动 7px 脏点、输入/撤销、换行与编码转换、保存清除 OK");
                // 直接把临时目录中的测试路径交给原生对话框之后的生产写入函数。
                root.update(cx, |v, cx| {
                    v.write_text(
                        id,
                        file,
                        save::Destination::picked(path.with_file_name("副本.txt"), true).unwrap(),
                        Some(asakoview_text::TextEncoding::Utf8Bom),
                        w,
                        cx,
                    )
                });
            }
            22 => {
                let file = entry.text().unwrap().file.clone();
                if file.borrow().saving {
                    return Ok(false);
                }
                let path = entry.path().unwrap();
                let copy = asakoview_text::load(&path.with_file_name("副本.txt"))?;
                ensure!(
                    copy.format.encoding == asakoview_text::TextEncoding::Utf8Bom
                        && copy.text == file.borrow().buf.text()
                );
                ensure!(
                    !file.borrow().is_dirty()
                        && file.borrow().format.encoding == asakoview_text::TextEncoding::Utf16Be
                        && asakoview_text::load(&path)?.format == file.borrow().format
                );
                asakoview_text::save_atomic(
                    &path,
                    "テスト",
                    &asakoview_text::FileFormat {
                        encoding: asakoview_text::TextEncoding::ShiftJis,
                        ..Default::default()
                    },
                )?;
                root.update(cx, |v, cx| {
                    v.choose_encoding(
                        id,
                        EncodingMode::Reopen,
                        asakoview_text::TextEncoding::ShiftJis,
                        w,
                        cx,
                    )
                });
            }
            23 => {
                let file = entry.text().unwrap().file.borrow();
                if file.format.encoding != asakoview_text::TextEncoding::ShiftJis {
                    return Ok(false);
                }
                ensure!(!file.is_dirty() && file.buf.text() == "テスト");
                drop(file);
                println!("HUD 编码、换行符、格式标脏、Ctrl+S 转码、独立副本及从磁盘重新解码 OK");
                shortcut(w, cx, "ctrl-w");
                self.stage = 5;
                return Ok(false);
            }
            5 => {
                let s = entry.text().unwrap();
                ensure!(s.file.borrow().preview.outline.len() == 2 && s.flow.list.item_count() > 2);
                let file = s.file.clone();
                let input = v.text_input.clone();
                // JSON 阅读态现在是结构树，只有切到源码后才有可落笔的正文几何。
                // 先确认树已打开，再经真正的快捷键切换，不直接改状态或绕开点击。
                ensure!(s.mode == ViewMode::Reading);
                shortcut(w, cx, "ctrl-e");
                draw(w, cx);
                let s = tab(cx, id).text().unwrap();
                ensure!(s.mode == ViewMode::Source);
                let p = s
                    .flow
                    .geometry
                    .borrow()
                    .iter()
                    .find_map(|h| {
                        let at = h.line.text.find("书")?;
                        Some(h.caret(h.start + at)?.center())
                    })
                    .ok_or_else(|| anyhow::anyhow!("JSON 源码中未找到“书”的光标位置"))?;
                click(w, cx, p);
                ensure!(tab(cx, id).text().unwrap().mode == ViewMode::Source);
                state(cx).restart_gate(true);
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(None, "锁定", None, w, cx)
                });
                ensure!(!text_editor::replace(id, 0..0, "禁止编辑", false, cx));
                state(cx).restart_gate(false);
                input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, "新", w, cx)
                });
                ensure!(
                    file.borrow().buf.text() == r#"{"标题":"新书","a":[1,2]}"#,
                    "编辑 JSON 时更改了无关格式"
                );
                self.stage = 24;
                return Ok(false);
            }
            24 => {
                let s = entry.text().unwrap();
                let file = s.file.clone();
                if !file.borrow().fresh() {
                    return Ok(false);
                }
                ensure!(
                    file.borrow().display(s.mode).text()[s.flow.head..].starts_with("书"),
                    "后台排版移动了 JSON 光标"
                );
                let path = entry.path().unwrap();
                let pos = s.flow.list.viewport_bounds().center();
                press(w, cx, pos, MouseButton::Right, 1);
                draw(w, cx);
                root.update(cx, |v, cx| check_popup(v, &path, w, cx))?;
                shortcut(w, cx, "escape");
                draw(w, cx);
                println!("文本正文菜单定位原文件及键盘关闭 OK");
                shortcut(w, cx, "ctrl-z");
                // 两个视图共用单行原文，不再用虚构的多行格式化文本判断树是否恢复。
                // 同时核对撤销、原文逐字还原、切回树后的真实行数及再次返回源码。
                ensure!(
                    !file.borrow().is_dirty()
                        && file.borrow().buf.text() == r#"{"标题":"书","a":[1,2]}"#
                );
                shortcut(w, cx, "ctrl-e");
                // 撤销已提交字节，结构索引在后台重建，下一阶段等待对应修订。
                self.stage = 32;
                return Ok(false);
            }
            32 => {
                let tree = entry.text().unwrap();
                if !tree.file.borrow().fresh() {
                    return Ok(false);
                }
                ensure!(tree.mode == ViewMode::Reading && tree.flow.list.item_count() > 2);
                shortcut(w, cx, "ctrl-e");
                ensure!(tab(cx, id).text().unwrap().mode == ViewMode::Source);
                shortcut(w, cx, "alt-z");
                ensure!(!app(cx).config.source_word_wrap);
                shortcut(w, cx, "ctrl-=");
                shortcut(w, cx, "ctrl-alt-=");
                ensure!(
                    tab(cx, id).flow().unwrap().zoom > 1.
                        && app(cx).config.content_font_size == 17.
                );
                shortcut(w, cx, "alt-z");
                shortcut(w, cx, "ctrl-alt-0");
                shortcut(w, cx, "ctrl-w");
                self.page = 12;
                root.update(cx, |v, cx| {
                    let id = v.nav.reading().unwrap();
                    edit(cx, id).jump(self.page);
                    v.act(Cmd::Mode, w, cx);
                });
                self.stage = 6;
                return Ok(false);
            }
            6 => {
                let s = entry.pdf().unwrap();
                let source = &s.source;
                if !source.pages.contains_key(&self.page) {
                    return Ok(false);
                }
                ensure!(source.current() == self.page && source.pages.len() <= 13);
                if !source.pages[&self.page].lines.is_empty() {
                    let expected = source.pages[&self.page].formatted_text().to_owned();
                    shortcut(w, cx, "ctrl-a");
                    ensure!(tab(cx, id).selection() == expected, "页眉或行号混入选择");
                }
                state(cx).config.reduce_motion = true;
                root.update(cx, |v, cx| v.act(Cmd::Minimap, w, cx));
                w.refresh();
                w.draw(cx).clear(cx);
                // Phase D 起右侧可能还有扩展启动栏，轨道只占 pane_host，不能拿整窗宽度验收。
                let chrome = root.read(cx).chrome;
                ensure!(
                    root.read(cx).rail_width() == 86.
                        && chrome.rail_width() == 86.
                        && tab(cx, id).flow().unwrap().list.viewport_bounds().right()
                            == chrome.pane_host.bounds().right() - px(86.)
                );
                shortcut(w, cx, "pagedown");
            }
            7 => {
                root.update(cx, |v, cx| v.act(Cmd::Minimap, w, cx));
                shortcut(w, cx, "ctrl-e");
                ensure!(doc(cx, id).current() == self.page + 1, "文字版返回页码错误");
                println!("JSON 树与源码、大纲、自动换行、两种缩放、PDF 懒加载及双向页码 OK");
                // 只碰 main 创建的独立测试目录。用同名目录模拟最后一笔原子替换失败。
                use asakoview_core::annotation::{Annotation, Color, Mark};
                let a = state(cx);
                ensure!(a.test);
                std::fs::create_dir(a.data_dir.as_ref().unwrap().join("annotations.toml"))?;
                a.notes.commit(
                    a.sessions[&id].pdf().unwrap(),
                    annotations::Annotate::Save,
                    None,
                    Some(Annotation {
                        id: 0,
                        page: 0,
                        color: Color::Sage,
                        mark: Mark::Ink {
                            width: 2.,
                            strokes: vec![vec![(0., 0.), (0.1, 0.1)]],
                        },
                    }),
                )?;
                shortcut(w, cx, "ctrl-q");
                self.stage = 50;
                return Ok(false);
            }
            50..=53 => {
                if app(cx).blocked() {
                    return Ok(false);
                }
                ensure!(
                    v.closing.is_some()
                        && app(cx).notes.unpersisted()
                        && app(cx).notes.write_error.is_some(),
                    "未落盘的标注不能静默退出"
                );
                if self.stage == 53 {
                    std::fs::remove_dir(
                        app(cx).data_dir.as_ref().unwrap().join("annotations.toml"),
                    )?;
                    // 回车重试更新退出；此测试没有安装包，排空后必须解除闸门。
                    shortcut(w, cx, "enter");
                } else {
                    shortcut(w, cx, "escape");
                    root.update(cx, |v, cx| match self.stage {
                        #[cfg(windows)]
                        50 => {
                            tray::request_exit(v, w, cx);
                        }
                        #[cfg(not(windows))]
                        50 => v.close_plan(save::Target::Quit, w, cx),
                        51 => v.close_plan(save::Target::Window, w, cx),
                        _ => v.close_plan(save::Target::Update, w, cx),
                    });
                }
            }
            54 => {
                if app(cx).blocked() {
                    return Ok(false);
                }
                ensure!(v.closing.is_none() && !app(cx).notes.unpersisted());
                let notes = asakoview_core::annotation::Notebook::load(
                    &app(cx).data_dir.as_ref().unwrap().join("annotations.toml"),
                )?;
                ensure!(notes.books[&doc(cx, id).meta.path].len() == 1);
                println!("Ctrl+Q、托盘退出、最后一窗、更新重启均阻止未落盘退出，修复后重试成功");
                shortcut(w, cx, "ctrl-w");
                self.stage = 8;
                return Ok(false);
            }
            8 => {
                let s = entry.text().unwrap();
                ensure!(s.flow.list.item_count() > 100 && s.flow.geometry.borrow().len() < 200);
                if self.frames.is_empty() {
                    let list = s.flow.list.clone();
                    let b = list.viewport_bounds();
                    ensure!(
                        root.read(cx).chrome.rail_width() == 12.
                            && b.right()
                                == root.read(cx).chrome.pane_host.bounds().right() - px(12.)
                    );
                    scroll(w, cx, false, -1.);
                    ensure!(tab(cx, id).flow().unwrap().motion.running());
                    let p = b.center();
                    let before = list.logical_scroll_top();
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: p,
                            delta: ScrollDelta::Pixels(point(px(0.), px(-13.))),
                            ..Default::default()
                        }),
                        cx,
                    );
                    ensure!(
                        !tab(cx, id).flow().unwrap().motion.running()
                            && list.logical_scroll_top().offset_in_item
                                == before.offset_in_item + px(13.),
                        "触控板未 1:1 接管"
                    );
                    press(w, cx, p, MouseButton::Middle, 1);
                    ensure!(matches!(root.read(cx).drag, Some(Drag::FlowPan(..))));
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            position: p - point(px(0.), px(12.)),
                            button: MouseButton::Middle,
                            ..Default::default()
                        }),
                        cx,
                    );
                    shortcut(w, cx, "space");
                    press(w, cx, p, MouseButton::Left, 1);
                    ensure!(matches!(root.read(cx).drag, Some(Drag::FlowPan(..))));
                    release(w, cx, p - point(px(0.), px(12.)), 1);
                    w.dispatch_event(
                        PlatformInput::KeyUp(gpui::KeyUpEvent {
                            keystroke: gpui::Keystroke::parse("space").unwrap(),
                        }),
                        cx,
                    );
                    ensure!(root.read(cx).space_tap.is_none() && !root.read(cx).space);
                    let mid = point(b.right() + px(6.), p.y);
                    click(w, cx, mid);
                    ensure!(
                        list.logical_scroll_top()
                            .item_ix
                            .abs_diff(list.item_count() / 2)
                            < 40,
                        "常规轨无法跳转中点"
                    );
                    root.update(cx, |v, cx| v.act(Cmd::Minimap, w, cx));
                    w.refresh();
                    w.draw(cx).clear(cx);
                    let mid = point(root.read(cx).chrome.rail.unwrap().bounds().center().x, p.y);
                    press(w, cx, mid, MouseButton::Left, 1);
                    ensure!(matches!(root.read(cx).drag, Some(Drag::FlowRail(_))));
                    let dest = point(mid.x, b.top() + b.size.height * 0.2);
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: dest,
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                    w.refresh();
                    w.draw(cx).clear(cx);
                    release(w, cx, dest, 1);
                    ensure!(
                        list.logical_scroll_top().item_ix < list.item_count() / 3,
                        "微缩轨抓取无法跨书漫游"
                    );
                    shortcut(w, cx, "ctrl-alt-[");
                    ensure!(app(cx).config.reading_margin_pct == 13);
                    shortcut(w, cx, "ctrl-alt-]");
                    ensure!(app(cx).config.reading_margin_pct == 14);
                    root.update(cx, |v, cx| v.act(Cmd::Reading, w, cx));
                    w.refresh();
                    w.draw(cx).clear(cx);
                    // 阅读设置新增选项后，留白滑块可能在折页下方。先滚到真实可见
                    // 的命中区再按下，仍由原控件响应拖动、修改首选项。
                    let scroll =
                        root.read(cx).settings_scroll[SettingsPage::Reading as usize].clone();
                    let track = root.read(cx).probes[MARGIN].get();
                    if !scroll.bounds().contains(&track.center()) {
                        scroll.set_offset(
                            scroll.offset()
                                + point(px(0.), scroll.bounds().center().y - track.center().y),
                        );
                        draw(w, cx);
                    }
                    let track = root.read(cx).probes[MARGIN].get();
                    ensure!(
                        scroll.bounds().contains(&track.center()),
                        "留白滑块不可见：{track:?} / {:?}",
                        scroll.bounds()
                    );
                    press(w, cx, track.center(), MouseButton::Left, 1);
                    ensure!(
                        matches!(root.read(cx).drag, Some(Drag::Margin(_))),
                        "留白滑块未命中"
                    );
                    release(w, cx, point(track.right(), track.center().y), 1);
                    ensure!(app(cx).config.reading_margin_pct == 35);
                    // 铺满时开关行号：测量实际字形起点而非只读配置。
                    let first_x =
                        |cx: &App| tab(cx, id).flow().unwrap().geometry.borrow()[0].origin.x;
                    root.update(cx, |v, cx| v.act(Cmd::Margin(0), w, cx));
                    w.refresh();
                    w.draw(cx).clear(cx);
                    let no_gutter = first_x(cx);
                    root.update(cx, |v, cx| v.act(Cmd::LineNumbers, w, cx));
                    w.refresh();
                    w.draw(cx).clear(cx);
                    ensure!(first_x(cx) - no_gutter == px(40.), "行号未留出独立轻量槽");
                    root.update(cx, |v, cx| v.act(Cmd::Margin(14), w, cx));
                    ensure!(
                        app(cx).config.reading_line_numbers
                            && root.read(cx).modal == Modal::Settings
                    );
                    shortcut(w, cx, "escape");
                    println!("像素接管、中键与空格抓手、双轨跳转与拖动、行号、留白滑块和快捷键 OK");
                    self.stage = 25;
                    return Ok(false);
                }
            }
            25 => {
                self.frames.push(scene);
                if self.frames.len() < 60 {
                    scroll(w, cx, false, -2.);
                    return Ok(false);
                }
                ensure!(
                    tab(cx, id)
                        .flow()
                        .unwrap()
                        .list
                        .logical_scroll_top()
                        .item_ix
                        > 0
                );
                self.frames.sort_by(f64::total_cmp);
                println!(
                    "长文 {} 字节 · {} 项 · 开启行号与微缩轨 60 帧场景构建 P50 {:.2} / P95 {:.2} ms",
                    tab(cx, id).text().unwrap().file.borrow().buf.text().len(),
                    tab(cx, id).flow().unwrap().list.item_count(),
                    self.frames[30],
                    self.frames[56]
                );
                // 在书中间找一行实测可见的正文，不让 Ctrl+End 或鼠标滚动掩盖退格跳顶。
                shortcut(w, cx, "ctrl-e");
                w.refresh();
                w.draw(cx).clear(cx);
                let list = tab(cx, id).flow().unwrap().list.clone();
                let viewport = list.viewport_bounds();
                let point = tab(cx, id)
                    .flow()
                    .unwrap()
                    .geometry
                    .borrow()
                    .iter()
                    .find(|h| {
                        h.origin.y > viewport.top() + px(80.)
                            && h.origin.y < viewport.bottom() - px(55.)
                            && h.line.len() > 4
                    })
                    .map(|h| h.origin + point(px(45.), h.height * 0.5))
                    .ok_or_else(|| anyhow::anyhow!("未找到可退格的正文行"))?;
                click(w, cx, point);
                let before = list.logical_scroll_top();
                for key in ["backspace", "ctrl-z", "enter", "ctrl-z"] {
                    shortcut(w, cx, key);
                    w.refresh();
                    w.draw(cx).clear(cx);
                    let top = list.logical_scroll_top();
                    ensure!(
                        top.item_ix == before.item_ix
                            && (top.offset_in_item - before.offset_in_item).abs() < px(1.),
                        "缩略图开启时 {key} 改变了可见首行位置"
                    );
                }
                shortcut(w, cx, "ctrl-e");
                shortcut(w, cx, "ctrl-f");
                root.update(cx, |v, cx| v.replace_text_in_range(None, "文旧词学", w, cx));
                draw(w, cx);
                let field = &root.read(cx).field;
                let a = field.field_point("文旧词".len()).unwrap();
                let b = field.field_point("文".len()).unwrap();
                press(w, cx, a, MouseButton::Left, 1);
                drag_tab(w, cx, b);
                release(w, cx, b, 1);
                shortcut(w, cx, "backspace");
                ensure!(
                    root.read(cx).field.value == "文学",
                    "输入框反向框选没有正确替换"
                );
                ensure!(
                    tab(cx, id).text().unwrap().flow.pending.is_some(),
                    "输入未自动触发搜索"
                );
                self.stage = 9;
                return Ok(false);
            }
            9 => {
                let s = entry.text().unwrap();
                if s.flow.pending.is_some() {
                    return Ok(false);
                }
                ensure!(
                    !s.flow.hits.is_empty() && !s.flow.range().is_empty(),
                    "搜索未定位"
                );
                let n = s.flow.hits.len();
                let viewport = s.flow.list.viewport_bounds();
                // 长文中间可能正好是 details、插图重试或代码操作栏；用实际可见正文做点击测试。
                let word = s
                    .flow
                    .geometry
                    .borrow()
                    .iter()
                    .filter(|h| h.line.len() > 4)
                    .map(|h| h.origin + point(px(10.), h.height * 0.5))
                    .filter(|p| viewport.contains(p))
                    .min_by_key(|p| f32::from((p.y - viewport.center().y).abs()) as usize)
                    .ok_or_else(|| anyhow::anyhow!("查找没有生成可点击正文"))?;
                click(w, cx, word);
                draw(w, cx);
                ensure!(
                    root.read(cx).find_open(cx)
                        && root.read(cx).modal == Modal::None
                        && tab(cx, id).text().unwrap().flow.hits.len() == n,
                    "点击正文后未保留搜索：open={} modal={:?} hits={} / {n}",
                    root.read(cx).find_open(cx),
                    root.read(cx).modal,
                    tab(cx, id).flow().unwrap().hits.len()
                );
                root.update(cx, |v, cx| v.act(Cmd::FindList, w, cx));
                draw(w, cx);
                let bounds = tab(cx, id)
                    .find()
                    .unwrap()
                    .scroll
                    .0
                    .borrow()
                    .base_handle
                    .bounds();
                ensure!(
                    bounds.size.height > px(90.) && root.read(cx).find_width > 0.,
                    "结果侧栏未展开"
                );
                if n > 1 {
                    click(w, cx, bounds.origin + point(px(80.), px(86.)));
                    let f = &tab(cx, id).text().unwrap().flow;
                    ensure!(
                        f.index == 1 && f.range() == f.hits.get(1).unwrap().range,
                        "第二项没有跳到实际匹配位置"
                    );
                }
                if n > 20 {
                    let h = tab(cx, id)
                        .find()
                        .unwrap()
                        .scroll
                        .0
                        .borrow()
                        .base_handle
                        .clone();
                    let start = point(bounds.right() + px(6.), bounds.top() + px(10.));
                    let end = point(start.x, bounds.bottom() - px(3.));
                    press(w, cx, start, MouseButton::Left, 1);
                    drag_tab(w, cx, end);
                    release(w, cx, end, 1);
                    draw(w, cx);
                    ensure!(
                        h.offset().y < -px(80.) && tab(cx, id).text().unwrap().flow.index == 1,
                        "结果滑块没有独立滚动"
                    );
                }
                shortcut(w, cx, "escape");
                ensure!(
                    !root.read(cx).find_open(cx)
                        && tab(cx, id).text().unwrap().flow.hits.is_empty()
                        && tab(cx, id).text().unwrap().flow.hits.capacity() == 0
                        && tab(cx, id).text().unwrap().flow.hit_items.capacity() == 0,
                    "手动关闭后残留搜索"
                );
                println!("输入自动检索、输入框反向划词、正文焦点、结果列表跳转与滚动、显式关闭 OK");
                let v = root.read(cx);
                let prior = v.nav.tabs.len();
                let p = v.probes[ADD_TAB].get().center();
                w.refresh();
                w.draw(cx).clear(cx);
                click(w, cx, p);
                let v = root.read(cx);
                let home = v.nav.active.unwrap();
                ensure!(
                    v.nav.home
                        && v.nav.tabs.len() == prior + 1
                        && v.tab_look(home, cx) == extensions::TabLook::named("home"),
                    "加号未创建主页"
                );
                // 模拟另一窗口在菜单打开后重排历史，仍只移除原本右击的记录。
                let target = app(cx).config.recent_files[0].clone();
                let count = app(cx).config.recent_files.len();
                v.books_scroll.set_offset(point(px(0.), px(-400.)));
                draw(w, cx);
                let pos = root.read(cx).probes[FIRST_RECENT].get().center();
                press(w, cx, pos, MouseButton::Right, 1);
                ensure!(
                    matches!(root.read(cx).modal, Modal::Recent(_)),
                    "最近阅读右键菜单未打开：{pos:?}"
                );
                state(cx).config.recent_files.swap(0, 1);
                draw(w, cx);
                root.update(cx, |v, cx| check_popup(v, &target, w, cx))?;
                let remove = root.read(cx).probes[REMOVE_RECENT].get().center();
                click(w, cx, remove);
                let recent = &app(cx).config.recent_files;
                ensure!(
                    recent.len() == count - 1 && !recent.contains(&target) && target.is_file(),
                    "移除历史记录影响了其他项目或原文件"
                );
                // 从真实主页开始走每种草稿的生产输入路径，包括空的 A1 和中文。
                // 撤销应能回到干净状态；关闭后不应残留“未保存”弹窗。
                for ext in ["txt", "docx", "xlsx", "csv", "json", "html", "py"] {
                    let start = root.read(cx).nav.active.unwrap();
                    root.update(cx, |v, cx| v.act(Cmd::NewDraft(ext), w, cx));
                    ensure!(!app(cx).sessions.contains_key(&start), "{ext} 未替换主页");
                    let draft = root.read(cx).nav.reading().unwrap();
                    let f = tab(cx, draft).text().unwrap().file.clone();
                    ensure!(f.borrow().path.is_none() && f.borrow().title().ends_with(ext));
                    let input = root.read(cx).text_input.clone();
                    input.update(cx, |input, cx| {
                        input.replace_text_in_range(None, "测试", w, cx)
                    });
                    ensure!(
                        f.borrow().buf.text().starts_with("测试") && f.borrow().is_dirty(),
                        "{ext} 输入失败"
                    );
                    shortcut(w, cx, "ctrl-z");
                    ensure!(!f.borrow().is_dirty(), "{ext} 草稿撤销失败");
                    shortcut(w, cx, "ctrl-w");
                    ensure!(!app(cx).sessions.contains_key(&draft), "{ext} 草稿未关闭");
                    shortcut(w, cx, "ctrl-t");
                }
                let home = root.read(cx).nav.active.unwrap();
                shortcut(w, cx, "ctrl-n");
                ensure!(
                    root.read(cx).nav.tabs.len() == prior + 1
                        && !app(cx).sessions.contains_key(&home),
                    "未原位替换主页"
                );
                shortcut(w, cx, "ctrl-shift-b");
                ensure!(app(cx).config.bars_collapsed && !root.read(cx).hud_visible(cx));
                shortcut(w, cx, "ctrl-shift-b");
                let swap = app(cx).config.swap_wheel_zoom;
                root.update(cx, |v, cx| {
                    v.act(Cmd::Reading, w, cx);
                    v.act(Cmd::Swap, w, cx);
                });
                ensure!(
                    root.read(cx).modal == Modal::Settings
                        && app(cx).config.swap_wheel_zoom != swap,
                    "在文本标签内无法设置 PDF 滚轮偏好"
                );
                root.update(cx, |v, cx| v.act(Cmd::Swap, w, cx));
                shortcut(w, cx, "escape");
                println!("加号新建主页、多格式草稿输入与撤销、原位替换、文本收展及跨格式设置 OK");
            }
            10 => {
                let input = v.text_input.clone();
                input.update(cx, |input, cx| {
                    input.replace_text_in_range(None, &"未命名草稿\n".repeat(120), w, cx)
                });
                check_dot(root, w, cx, true)?;
                shortcut(w, cx, "ctrl-q");
                ensure!(root.read(cx).closing.is_some(), "Ctrl+Q 丢稿");
                #[cfg(windows)]
                {
                    shortcut(w, cx, "escape");
                    ensure!(
                        root.update(cx, |v, cx| tray::request_exit(v, w, cx))
                            && root.read(cx).closing.is_some(),
                        "托盘退出时没有要求恢复草稿确认窗口"
                    );
                    println!("托盘退出保留未保存草稿确认通过");
                }
            }
            11 => {
                shortcut(w, cx, "escape");
                let mut b = w.bounds();
                b.origin += point(px(75.), px(130.));
                open_window(Some(b), None, false, cx).detach();
                self.stage = 29;
                return Ok(false);
            }
            // 在空窗发起退出，另一窗同时保留已命名长文和未命名草稿。
            29..=31 => {
                let Some(other) = cx.windows().into_iter().find(|h| *h != w.window_handle()) else {
                    return Ok(false);
                };
                let initiator = other.downcast::<WorkspaceWindow>().unwrap().entity(cx)?;
                let long = v.nav.tabs[0];
                let file = tab(cx, long).text().unwrap().file.clone();
                if file.borrow().saving {
                    return Ok(false);
                }
                let path = file.borrow().path.clone().unwrap();
                match self.stage {
                    29 => {
                        text_editor::replace(long, 0..0, "跨窗保存", false, cx);
                        other.update(cx, |_, w, cx| {
                            draw(w, cx);
                            shortcut(w, cx, "ctrl-q");
                            draw(w, cx);
                            shortcut(w, cx, "enter");
                        })?;
                        ensure!(file.borrow().saving, "退出确认未开始保存另一窗口的长文");
                        // 保存期间再编辑，不能让旧回调越过新修订。
                        text_editor::replace(long, 0..0, "新修订", false, cx);
                    }
                    30 => {
                        ensure!(asakoview_text::load(&path)?.text.starts_with("跨窗保存"));
                        ensure!(initiator.read(cx).closing.is_some() && file.borrow().is_dirty());
                        std::fs::write(&path, "外部改动")?;
                        other.update(cx, |_, w, cx| {
                            draw(w, cx);
                            shortcut(w, cx, "enter");
                        })?;
                        ensure!(file.borrow().saving, "跨窗保存后确认框仍在忙");
                    }
                    _ => {
                        let view = initiator.read(cx);
                        ensure!(
                            view.closing.is_none()
                                && view
                                    .toast
                                    .as_ref()
                                    .is_some_and(|t| t.message.contains("Ctrl+Shift+S")),
                            "冲突未回到发起窗"
                        );
                        ensure!(
                            std::fs::read_to_string(path)? == "外部改动"
                                && file.borrow().buf.text().starts_with("新修订")
                        );
                        text_editor::history(long, false, cx);
                        println!("跨窗退出、回车保存、新修订复查与外部冲突保留两份内容 OK");
                        self.stage = 26;
                        return Ok(false);
                    }
                }
            }
            26 => {
                let Some(other) = cx.windows().into_iter().find(|h| *h != w.window_handle()) else {
                    return Ok(false);
                };
                let p = v.probes[ACTIVE_DOT].get().center() - point(px(32.), px(0.));
                // 空栏同样使用本帧的 StripLayout。固定 y=60 已不在 Phase D 的水平热区内。
                let dest = other.downcast::<WorkspaceWindow>().unwrap().entity(cx)?;
                let bar = dest.read(cx).strip.bounds();
                let end = other.update(cx, |_, other, _| {
                    // 隐藏窗口由 Windows 级联，两栏重叠时本窗优先。选择目标栏露出的那一端。
                    let x = f32::from(bar.left()) + 4.;
                    let top = on_bar(w, other, x, f32::from(bar.top()) + 2.);
                    let bottom = on_bar(w, other, x, 54.);
                    if top.y < px(0.) { top } else { bottom }
                })?;
                press(w, cx, p, MouseButton::Left, 1);
                drag_tab(w, cx, end);
                ensure!(
                    app(cx)
                        .tab_dock
                        .is_some_and(|d| d.target_window == other.window_id()
                            && d.column.is_none()
                            && d.insert_index == 0
                            && d.tab_id == id),
                    "空窗未命中：{p:?} → {end:?}，{:?}",
                    app(cx).tab_dock
                );
                other.update(cx, |_, w, cx| draw(w, cx))?;
                ensure!(dest.read(cx).probes[DOCK_LINE].get().size.width == px(3.));
                shortcut(w, cx, "escape");
                release(w, cx, end, 1);
                draw(w, cx);
                press(w, cx, p, MouseButton::Right, 1);
                draw(w, cx);
                // 高频合并已经直出，不需要展开“移动”分组。
                let menu = root.read(cx).probes[MERGE_TAB].get();
                ensure!(menu.size.height > px(0.), "标签右键没有合并入口");
                click(w, cx, menu.center());
                ensure!(
                    dest.read(cx).nav.reading() == Some(id)
                        && !root.read(cx).nav.tabs.contains(&id),
                    "右键合并未转移草稿"
                );
                println!("空栏插入线、右键合并未保存草稿 OK");
                for _ in 0..7 {
                    shortcut(w, cx, "ctrl-t");
                }
                draw(w, cx);
            }
            28 => {
                check_dot(root, w, cx, true)?;
                shortcut(w, cx, "ctrl-z");
                ensure!(!tab(cx, id).text().unwrap().file.borrow().is_dirty());
                check_dot(root, w, cx, false)?;
                println!("长文检索、草稿退出保护、拖回后光标/滚动/模式、缓冲及撤销栈保留 OK");
                if app(cx).safe_mode {
                    ensure!(app(cx).mods.catalog.installed.is_empty());
                    return Ok(true);
                }
                let i = app(cx)
                    .mods
                    .catalog
                    .installed
                    .iter()
                    .position(|i| i.plugin.manifest.id == "session-test")
                    .ok_or_else(|| anyhow::anyhow!("找不到测试脚本"))?;
                let file = app(cx).data_dir.as_ref().unwrap().join("脚本.md");
                std::fs::write(&file, "测试")?;
                root.update(cx, |v, cx| v.load_tabs(vec![file], None, w, cx));
                ensure!(
                    !app(cx).mods.catalog.installed[i]
                        .script()
                        .unwrap()
                        .logs()
                        .is_empty()
                );
                self.stage = 12;
                return Ok(false);
            }
            12 => {
                let i = app(cx)
                    .mods
                    .catalog
                    .installed
                    .iter()
                    .position(|i| i.plugin.manifest.id == "session-test")
                    .unwrap();
                root.update(cx, |v, cx| v.act(Cmd::Run(i, 0), w, cx));
            }
            _ => {
                let a = app(cx);
                if !a.mods.running.is_empty() || entry.text().unwrap().file.borrow().saving {
                    return Ok(false);
                }
                let plugin = a
                    .mods
                    .catalog
                    .installed
                    .iter()
                    .find(|i| i.plugin.manifest.id == "session-test")
                    .unwrap();
                let logs = plugin.script().unwrap().logs();
                ensure!(
                    logs.iter().any(|l| l.message == "打开:markdown")
                        && logs.iter().any(|l| l.message == "模式:source")
                        && logs.iter().any(|l| l.message == "保存:脚本.md"),
                    "钩子日志缺失：{logs:?}"
                );
                ensure!(
                    a.config.theme_id == "obsidian"
                        && a.config.content_font_size == 19.
                        && entry.flow().unwrap().zoom > 1.
                );
                ensure!(std::fs::read_to_string(entry.path().unwrap())? == "替换插入完成");
                println!("Rhai 上下文、动作队列、主题、配置、命令、三类文档钩子与日志 OK");
                text_view::smoke::start(root, w, cx)?;
                self.stage = 60;
                self.start = Instant::now();
                return Ok(false);
            }
        }

        self.stage += 1;
        Ok(false)
    }
}
