//! 视口用原图物理像素描述。相机只有一个倍率和一个中心点，双页、底图、细节、
//! 定位框都从同一份屏幕快照投影，避免高 DPI 下的 100% 变成 150%。
use super::*;
use raster::Rect;
mod vector;
mod zoom;
pub(crate) use vector::{Vector, VectorView};
/// 相机统一访问点：SVG 属于文本，不能把它伪装成 Picture（否则保存/关闭会路由到图像编辑器）。
fn camera(e: &TabEntry) -> &Camera {
    match &e.content {
        TabContent::Text(s) => &s.vector.camera,
        TabContent::Picture(p) => &p.camera,
        _ => unreachable!(),
    }
}
fn camera_mut(e: &mut TabEntry) -> &mut Camera {
    match &mut e.content {
        TabContent::Text(s) => &mut s.vector.camera,
        TabContent::Picture(p) => &mut p.camera,
        _ => unreachable!(),
    }
}
/// 预设只参与铺底。每帧按 ID 解析，因此改目录不用清纹理缓存或重启动画。
pub(crate) fn paint_view_ground(
    ground: config::PictureGround,
    area: Bounds<Pixels>,
    w: &mut Window,
    t: Theme,
    cx: &App,
) {
    if let config::PictureGround::Paper(id) = ground {
        if let Some(p) = app(cx).config.paper(id) {
            w.paint_quad(gpui::fill(area, rgb(paper::packed(p.paper_color))));
        } else {
            paint_ground(config::PictureGround::Transparent, area, w, t);
        }
    } else {
        paint_ground(ground, area, w, t);
    }
}
/// 两种棋盘各只生成一块可重复贴图，避免高分屏每帧创建成千上万个小矩形。
pub(crate) fn paint_ground(
    ground: asakoview_core::config::PictureGround,
    area: Bounds<Pixels>,
    w: &mut Window,
    t: Theme,
) {
    use asakoview_core::config::PictureGround::*;
    use std::sync::OnceLock;
    static LIGHT: OnceLock<Image> = OnceLock::new();
    static DARK: OnceLock<Image> = OnceLock::new();
    let (tile, lo, hi) = match ground {
        Transparent => (&LIGHT, 222, 242),
        DarkTransparent => (&DARK, 38, 53),
        _ => {
            w.paint_quad(gpui::fill(
                area,
                match ground {
                    White => rgb(0xffffff),
                    Black => rgb(0),
                    _ => t.canvas,
                },
            ));
            return;
        }
    };
    // 图集在高 DPI 下会线性采样，直接平铺会把边界外的透明像素混进来。
    // 四周多存一个相邻格像素，只展示中间 256 × 256 区域，消除亮缝。
    let texture = tile.get_or_init(|| {
        raster::texture(image::RgbaImage::from_fn(258, 258, |x, y| {
            let g = if (x.div_ceil(16) + y.div_ceil(16)) % 2 == 0 {
                lo
            } else {
                hi
            };
            image::Rgba([g, g, g, 255])
        }))
    });
    let mut origin = area.origin;
    while origin.y < area.bottom() {
        origin.x = area.origin.x;
        while origin.x < area.right() {
            let b = Bounds::new(origin, size(px(256.), px(256.)));
            let padded = Bounds::new(origin - point(px(1.), px(1.)), size(px(258.), px(258.)));
            // paint_image 的子矩形会收紧源纹素边界。只裁目的区域，让采样仍能看到保护边。
            w.with_content_mask(Some(gpui::ContentMask { bounds: b }), |w| {
                let _ = w.paint_image(
                    padded,
                    padded,
                    Default::default(),
                    texture.clone(),
                    0,
                    false,
                );
            });
            origin.x += px(256.);
        }
        origin.y += px(256.);
    }
}
type XY = (f64, f64);
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Fit {
    #[default]
    Page,
    Width,
    Actual,
    Free,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum ReturnView {
    Page,
    Width,
    Free { zoom: f64, center: XY },
}
struct Chase {
    target: f64,
    cursor: XY,
    at: Instant,
}
#[derive(Default)]
pub(super) struct Camera {
    pub zoom: f64,
    center: XY,
    extent: XY,
    screen: XY,
    origin: XY,
    dpi: f64,
    // 画布大小不变时，切换作用域或修改留白也要重新计算适应倍率。
    fit_margin: bool,
    confined: bool,
    mode: Fit,
    // 和临时倍率分开记录上次解析的偏好，避免重画、切标签或修改其他设置打断滚轮缩放。
    policy: Option<zoom::Policy>,
    chase: Option<Chase>,
    // 双击是临时查看细节，不进入 Policy、持久化记录或下张图。
    return_view: Option<ReturnView>,
    generation: u64,
}
impl Camera {
    pub fn reset(&mut self) {
        let policy = self.policy;
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
        if let Some(policy) = policy {
            self.apply_policy(policy, true, None);
        }
    }
    /// 新图尺寸可能尚未到达。只保留倍率，不沿用上一张的坐标，避免小图落在视野外。
    pub(super) fn change_image(&mut self, keep: bool) {
        let (zoom, mode) = (self.zoom, self.mode);
        self.reset();
        if keep && mode == Fit::Actual {
            self.actual(None);
        } else if keep && zoom > 0. {
            self.absolute(zoom);
        }
    }
    /// 换图与重载不能沿用旧图的单击或临时返回点，即使两张图的尺寸相同。
    pub(super) fn invalidate_image(&mut self) {
        self.return_view = None;
        self.generation = self.generation.wrapping_add(1);
    }
    fn arrange(&mut self, extent: XY, screen: XY, dpi: f64, fit_margin: bool) {
        let changed = self.extent != extent;
        if changed && self.extent != (0., 0.) {
            self.invalidate_image();
        }
        let margin_changed = self.fit_margin != fit_margin;
        self.fit_margin = fit_margin;
        // 自由缩放和拖动不受适应边距影响，尤其不能打断尚未结束的锚点动画。
        if !changed
            && self.screen == screen
            && self.dpi == dpi
            && (!margin_changed || self.mode == Fit::Free)
        {
            return;
        }
        if self.extent == (0., 0.) {
            self.center = (extent.0 * 0.5, extent.1 * 0.5);
        }
        self.extent = extent;
        self.screen = screen;
        self.dpi = dpi;
        self.chase = None;
        match self.mode {
            Fit::Actual => {
                self.zoom = 1.;
                self.constrain();
            }
            Fit::Free if self.zoom > 0. => self.constrain(),
            _ => self.fit(self.mode == Fit::Width),
        }
    }
    fn factor(&self) -> f64 {
        self.zoom / self.dpi.max(0.01)
    }
    fn mid(&self) -> XY {
        (self.screen.0 * 0.5, self.screen.1 * 0.5)
    }
    pub fn fit(&mut self, width: bool) {
        self.return_view = None;
        self.chase = None;
        self.mode = if width { Fit::Width } else { Fit::Page };
        let (w, h) = self.extent;
        if w == 0. || h == 0. {
            return;
        }
        // screen 是工具栏、底栏之外的逻辑画布；两轴共用同一倍率，DPI 只乘一次。
        // 不套用手动缩放的上限，否则小图在高 DPI 下即使适宽也到不了边。
        let inset = if self.fit_margin { 8. } else { 0. };
        let zx = (self.screen.0 - inset * 2.).max(1.) / w;
        let zy = (self.screen.1 - inset * 2.).max(1.) / h;
        self.zoom = self.dpi * if width { zx } else { zx.min(zy) };
        self.center = (w / 2., if width { 0. } else { h / 2. });
        self.constrain();
    }
    fn constrain(&mut self) {
        // 适宽仍从图顶开始；手动平移、锚点缩放进入自由模式后可把图边移至窗口中央。
        if !self.confined && matches!(self.mode, Fit::Free | Fit::Actual) {
            return;
        }
        let mid = self.mid();
        let k = self.factor();
        let clamp = |v: f64, span: f64, half: f64| {
            let edge = (half / k).min(span / 2.);
            v.clamp(edge, span - edge)
        };
        self.center = (
            clamp(self.center.0, self.extent.0, mid.0),
            clamp(self.center.1, self.extent.1, mid.1),
        );
    }
    fn anchored(&mut self, z: f64, cursor: XY) {
        if self.zoom <= 0. {
            return;
        }
        let mid = self.mid();
        let d = self.dpi * (1. / self.zoom - 1. / z);
        self.center.0 += (cursor.0 - mid.0) * d;
        self.center.1 += (cursor.1 - mid.1) * d;
        self.zoom = z;
        self.mode = Fit::Free;
        self.constrain();
    }
    pub fn absolute(&mut self, z: f64) {
        self.return_view = None;
        self.chase = None;
        // 解码前指定的自由倍率也要留到首帧。
        if self.extent == (0., 0.) {
            self.mode = Fit::Free;
            self.zoom = z.clamp(0.001, 64.);
            return;
        }
        self.anchored(z.clamp(0.001, 64.), self.mid());
    }
    fn actual(&mut self, anchor: Option<XY>) {
        self.return_view = None;
        // zoom 是物理像素倍率，绘制时 factor 再除以 DPI。双击保留鼠标下的像素，
        // 菜单则以画布中心为锚点；即使首帧还在解码也能明确标为 Actual。
        self.chase = None;
        self.anchored(1., anchor.unwrap_or_else(|| self.mid()));
        self.zoom = 1.;
        self.mode = Fit::Actual;
    }
    fn inspect(&mut self, anchor: XY, back: DoubleClickReturn) {
        self.chase = None;
        // 适宽或自由缩放恰好等于 100% 也不代表正在查看实际大小。
        let saved = match self.mode {
            Fit::Actual => return self.return_from_actual(back),
            Fit::Page => ReturnView::Page,
            Fit::Width => ReturnView::Width,
            Fit::Free => ReturnView::Free {
                zoom: self.zoom,
                center: self.center,
            },
        };
        self.actual(Some(anchor));
        self.return_view = Some(saved);
    }
    fn return_from_actual(&mut self, back: DoubleClickReturn) {
        let target = match back {
            DoubleClickReturn::FitWindow => ReturnView::Page,
            DoubleClickReturn::FitWidth => ReturnView::Width,
            DoubleClickReturn::Previous => self.return_view.take().unwrap_or(ReturnView::Page),
        };
        match target {
            ReturnView::Page => self.fit(false),
            ReturnView::Width => self.fit(true),
            ReturnView::Free { zoom, center } => {
                self.mode = Fit::Free;
                self.zoom = zoom;
                self.center = center;
                self.constrain();
            }
        }
    }
    pub(super) fn active(&self, cmd: Cmd) -> bool {
        matches!(
            (self.mode, cmd),
            (Fit::Page, Cmd::Fit(false))
                | (Fit::Width, Cmd::Fit(true))
                | (Fit::Actual, Cmd::Zoom(1.))
        )
    }
    pub fn step(&mut self, f: f64, instant: bool) {
        self.wheel(f, self.mid(), instant);
    }
    /// 缩放跟随期间优先解出光标所指区域，而不是永远围绕视口中心预读。
    pub(super) fn zoom_target(&self) -> Option<(f64, XY)> {
        self.chase.as_ref().map(|m| (m.target, m.cursor))
    }
    fn wheel(&mut self, f: f64, cursor: XY, instant: bool) {
        if self.zoom <= 0. || !f.is_finite() || f <= 0. {
            return;
        }
        self.return_view = None;
        let now = Instant::now();
        self.sample(now);
        // 与 PDF 的 4.6 格翻倍、55ms 指数跟随一致。反向从眼前画面开始，绝不反冲。
        let base = self
            .chase
            .as_ref()
            .filter(|m| (m.target - self.zoom) * (f - 1.) > 0.)
            .map_or(self.zoom, |m| m.target);
        let target = (base * f).clamp(0.001, 64.);
        self.mode = Fit::Free;
        if instant {
            self.chase = None;
            self.anchored(target, cursor);
        } else {
            self.chase = Some(Chase {
                target,
                cursor,
                at: now,
            });
        }
    }
    fn sample(&mut self, now: Instant) {
        let Some(mut m) = self.chase.take() else {
            return;
        };
        let dt = now.saturating_duration_since(m.at).as_secs_f64();
        let z = m.target + (self.zoom - m.target) * (-dt / 0.055).exp();
        if (z - m.target).abs() < 0.00015 * m.target {
            self.anchored(m.target, m.cursor);
        } else {
            self.anchored(z, m.cursor);
            m.at = now;
            self.chase = Some(m);
        }
    }
    fn rect(&self) -> Rect {
        self.rect_at(self.center)
    }
    fn rect_at(&self, center: XY) -> Rect {
        let (x, y) = self.mid();
        let f = self.factor();
        // 100% 逐像素对齐，避免奇数尺寸的视口把一根细线模糊成两根。
        let align = |p: f64| {
            if self.zoom == 1. {
                (p * self.dpi).round() / self.dpi
            } else {
                p
            }
        };
        Rect {
            x: align(x - center.0 * f),
            y: align(y - center.1 * f),
            w: self.extent.0 * f,
            h: self.extent.1 * f,
        }
    }
}
impl Picture {
    /// 两张分辨率不同的图按图内相对坐标对齐，不把窗口像素误当成原图像素。
    pub(crate) fn linked_view(&self) -> Option<(f64, f64, f64)> {
        let c = &self.camera;
        (c.zoom > 0. && c.extent.0 > 0. && c.extent.1 > 0.)
            .then(|| (c.center.0 / c.extent.0, c.center.1 / c.extent.1, c.zoom))
    }
    pub(crate) fn linked_move(&mut self, dx: f64, dy: f64, scale: f64) {
        self.camera.follow(dx, dy, scale);
    }
}
impl Camera {
    /// 同步量以原图宽高为单位，保留两边各自的起始缩放和中心。
    fn follow(&mut self, dx: f64, dy: f64, scale: f64) {
        if self.zoom <= 0. || self.extent.0 <= 0. || self.extent.1 <= 0. {
            return;
        }
        self.return_view = None;
        self.chase = None;
        self.mode = Fit::Free;
        self.zoom = (self.zoom * scale).clamp(0.001, 64.);
        self.center.0 += dx * self.extent.0;
        self.center.1 += dy * self.extent.1;
        self.constrain();
    }
}
#[derive(Clone, Copy)]
pub struct PanClick {
    id: TabId,
    generation: u64,
    button: MouseButton,
    count: usize,
    started: bool,
    pair: bool,
}
impl PanClick {
    fn moved(&mut self, delta: Point<Pixels>) -> bool {
        let (x, y) = xy(delta);
        self.started |= x * x + y * y > 16.;
        self.started
    }
}
#[derive(Default)]
pub(crate) struct CanvasClicks {
    // 根捕获只把上一击保留给本次按下。若被浮层吃掉，下次捕获就自然断串。
    completed: Option<PanClick>,
    previous: Option<PanClick>,
}
impl CanvasClicks {
    pub(crate) fn capture(&mut self) {
        self.previous = self.completed.take();
    }
    fn begin(&mut self, id: TabId, generation: u64, button: MouseButton, count: usize) -> PanClick {
        let pair = self.previous.take().is_some_and(|p| {
            p.id == id
                && p.generation == generation
                && p.button == button
                && count > 1
                && p.count.checked_add(1) == Some(count)
        });
        PanClick {
            id,
            generation,
            button,
            count,
            started: false,
            pair,
        }
    }
    fn finish(&mut self, click: PanClick) -> bool {
        self.completed = (!click.started && !click.pair).then_some(click);
        !click.started && click.pair
    }
}
impl TabEntry {
    pub(crate) fn end_inspection(&mut self) {
        if self.has_picture_camera() {
            camera_mut(self).return_view = None;
        }
    }
}
/// 捕获在窗口上；光标移出小地图或进度条仍能持续追踪到释放。
#[derive(Clone, Copy)]
pub enum Grab {
    Pan(TabId, Point<Pixels>, XY, PanClick),
    Map(TabId, Rect, XY),
    Strip(TabId, u64),
    Timeline(TabId, usize, usize),
}
fn xy(p: Point<Pixels>) -> XY {
    (f32::from(p.x) as f64, f32::from(p.y) as f64)
}
// 直接使用 GPUI 本帧实测的画布，不依赖窗口宽度、图像投影或可能正在收起的底栏。
type CanvasBounds = Bounds<Pixels>;

fn near_bottom(area: CanvasBounds, point: Point<Pixels>, was_near: bool) -> bool {
    let threshold = if was_near { 84. } else { 56. };
    area.contains(&point) && area.bottom() - point.y <= px(threshold)
}

fn track_handle(id: TabId, area: CanvasBounds, w: &mut Window) {
    // 捕获阶段只观察坐标，不插入命中层，不截断下游平移、滚轮或右键。
    let update = move |position: Option<Point<Pixels>>, cx: &mut App| {
        let Some(entry) = state(cx).sessions.get_mut(&id) else {
            return;
        };
        let owner = entry.owner;
        let Some(p) = entry.picture_mut() else { return };
        let near =
            p.bar_folded && position.is_some_and(|pos| near_bottom(area, pos, p.handle_near));
        if near != p.handle_near {
            p.handle_near = near;
            cx.notify(owner);
        }
    };
    w.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, _, cx| {
        if phase.capture() {
            update(Some(e.position), cx);
        }
    });
    // 从底边直接离窗不会产生位于画布外的 MouseMove。
    w.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, _, cx| {
        if phase.capture() {
            update(None, cx);
        }
    });
}

impl Picture {
    pub(crate) fn sortable(&self) -> bool {
        !self.gallery && !self.online()
    }
    /// 双页或候场时以实际呈现的命中对象为准。首次加载失败尚无画面时仍可定位原件。
    pub(crate) fn context_path(&self) -> Option<PathBuf> {
        if self.online() {
            return None;
        }
        let path = self.menu_original();
        (!path.as_os_str().is_empty()).then(|| path.to_path_buf())
    }
    pub(super) fn menu_original(&self) -> &Path {
        self.menu_hit.as_ref().map_or(&self.path, |h| &h.path)
    }
}
impl WorkspaceWindow {
    pub fn picture_drag(
        &mut self,
        grab: Grab,
        p: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.nav.reading() else {
            return;
        };
        let (x, y) = xy(p);
        match grab {
            Grab::Timeline(tab, slot, index) if tab == id && index == pic(cx, id).index => {
                if let Some(g) = self.tracks.geometry(slot + 1)
                    && let Some(player) = pic_mut(cx, id).player_mut(slot)
                {
                    self.tracks.point(id, slot + 1, p.x);
                    if !g.track.contains(&p) {
                        self.tracks.leave();
                    }
                    player.seek(f64::from(g.fraction(p.x)));
                    cx.notify();
                }
                return;
            }
            Grab::Strip(tab, revision) if tab == id && pic(cx, id).list_revision == revision => {
                let Some(g) = self.tracks.geometry(0) else {
                    return;
                };
                self.tracks.point(id, 0, p.x);
                if !g.track.contains(&p) {
                    self.tracks.leave();
                }
                let picture = pic(cx, id);
                if picture.files.len() == 1 {
                    return;
                }
                let rtl = picture.right_to_left();
                let progress = picture.indicator() as f32 / (picture.files.len() - 1) as f32;
                let forward = g.forward(p.x, progress, rtl);
                let i = g.index(p.x, picture.files.len(), rtl);
                self.strip_input(id, i, forward, w, cx);
                return;
            }
            Grab::Map(tab, b, off) if tab == id => {
                let c = camera_mut(tab_mut(cx, id));
                c.center = (
                    (x - b.x - off.0) / b.w * c.extent.0,
                    (y - b.y - off.1) / b.h * c.extent.1,
                );
            }
            Grab::Pan(tab, origin, center, mut click) if tab == id => {
                let back = prefs(cx).pictures.double_click_return;
                let c = camera_mut(tab_mut(cx, id));
                if click.generation != c.generation {
                    return;
                }
                let release = self.drag.is_none();
                if !click.moved(origin - p) {
                    if release
                        && self.modal == Modal::None
                        && !self.frame.bare
                        && self.canvas_clicks.finish(click)
                    {
                        let (x, y) = xy(origin);
                        c.inspect((x - c.origin.0, y - c.origin.1), back);
                        if let Some(split) = &mut self.split {
                            split.reset_sync();
                        }
                        cx.notify();
                    }
                    return;
                }
                // 抬键时捕获层已经 take 了 drag，不能把它重新装回窗口。
                if !release {
                    self.drag = Some(Drag::Picture(Grab::Pan(tab, origin, center, click)));
                }
                let (dx, dy) = xy(origin - p);
                if c.factor() <= 0. {
                    return;
                }
                c.center = (center.0 + dx / c.factor(), center.1 + dy / c.factor());
            }
            _ => return,
        }
        let c = camera_mut(tab_mut(cx, id));
        c.chase = None;
        if c.mode != Fit::Actual {
            c.mode = Fit::Free;
        }
        c.constrain();
        if matches!(grab, Grab::Pan(..)) {
            self.pan_samples.push(Instant::now(), c.center);
        }
        cx.notify();
    }
    fn picture_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else {
            return;
        };
        let grip = prefs(cx).pictures.window_grip;
        let moving = matches!(
            (grip, e.button),
            (WindowGrip::Left, MouseButton::Left) | (WindowGrip::Middle, MouseButton::Middle)
        );
        // F10 保留原有左键拖窗，Alt 可临时改为平移画面。
        if self.drag_window(e, w) || (moving && !e.modifiers.alt && self.drag_picture_window(e, w))
        {
            return;
        }
        let c = camera_mut(tab_mut(cx, id));
        c.chase = None;
        self.pan_samples = Default::default();
        self.drag_button = e.button;
        let click = self
            .canvas_clicks
            .begin(id, c.generation, e.button, e.click_count);
        self.drag = Some(Drag::Picture(Grab::Pan(id, e.position, c.center, click)));
        cx.notify();
    }
    fn picture_scroll(&mut self, e: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.reading() else {
            return;
        };
        if self.drag.is_some() || self.modal != Modal::None {
            return;
        }
        let key = controls::chord(&e.modifiers, "wheel");
        let (count, precise) = match e.delta {
            ScrollDelta::Lines(d) => (
                motion::notches(if d.y == 0. { d.x } else { d.y }, e.modifiers.shift),
                false,
            ),
            ScrollDelta::Pixels(d) => (
                f32::from(if d.y == px(0.) { d.x } else { d.y }) as f64 / 80.,
                true,
            ),
        };
        if count == 0. {
            return;
        }
        let instant = precise || cx.reduce_motion() || prefs(cx).reduce_motion;
        // 单文件没有翻页动作；普通滚轮和配置的缩放滚轮都锚定光标。
        if tab(cx, id).text().is_some() {
            if key == "wheel"
                || key == prefs(cx).pictures.zoom_wheel
                || key == prefs(cx).pictures.wheel
            {
                let (x, y) = xy(e.position);
                let c = camera_mut(tab_mut(cx, id));
                c.wheel(
                    2f64.powf(count / 4.6),
                    (x - c.origin.0, y - c.origin.1),
                    instant,
                );
                self.manual_zoom(id, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        let p = pic_mut(cx, id);
        if key == p.prefs.wheel {
            let now = Instant::now();
            if p.wheel * count < 0.
                || p.last_wheel
                    .is_none_or(|t| now.duration_since(t) > Duration::from_millis(300))
            {
                p.wheel = 0.;
            }
            p.last_wheel = Some(now);
            p.wheel += count;
            let n = p.wheel.abs().floor() as usize;
            if n > 0 {
                let next = p.wheel < 0.;
                p.wheel = p.wheel.fract();
                let steps = n.min(isize::MAX as usize) as isize;
                let steps = if next { steps } else { -steps };
                // 看图默认滚轮是翻图，不会产生相机位移。只广播原始格数一次，
                // 每栏按自己的单双页、封面和首尾规则消费，不从图片下标反推方向。
                if let Some(s) = self.split.as_mut().filter(|s| s.linked) {
                    s.reset_sync();
                    let peers: Vec<_> = s
                        .visible_ids()
                        .filter(|&i| i != id && tab(cx, i).picture().is_some())
                        .collect();
                    for peer in peers {
                        self.picture_steps(peer, steps, w, cx);
                    }
                }
                self.picture_steps(id, steps, w, cx);
            }
        } else if key == p.prefs.zoom_wheel {
            let (x, y) = xy(e.position);
            let (left, top) = p.camera.origin;
            p.camera
                .wheel(2f64.powf(count / 4.6), (x - left, y - top), instant);
            self.manual_zoom(id, cx);
            if self.split.is_some() {
                self.pulse_tab(id, cx);
            }
            cx.notify();
        }
        cx.stop_propagation();
    }
    fn picture_map(&self, id: TabId, layout: Vec<(PathBuf, Rect)>, cx: &Context<Self>) -> Div {
        let c = camera(tab(cx, id));
        let t = theme(cx);
        let sampling = sampling::gpu(prefs(cx).pictures.sampling);
        let k = (172. / c.extent.0).min(126. / c.extent.1);
        let (mw, mh) = (c.extent.0 * k, c.extent.1 * k);
        let (bw, bh) = (
            (c.screen.0 / c.factor() * k).min(mw),
            (c.screen.1 / c.factor() * k).min(mh),
        );
        let (l, top) = (c.center.0 * k - bw / 2., c.center.1 * k - bh / 2.);
        let (left, up) = (c.origin.0 + c.screen.0 - mw - 22., c.origin.1 + 22.);
        let m = Rect {
            x: left,
            y: up,
            w: mw,
            h: mh,
        };
        let r = c.rect();
        let f = k / c.factor();
        let held = matches!(self.drag, Some(Drag::Picture(Grab::Map(..))));
        panel(t)
            .absolute()
            .right(px(15.))
            .top(px(15.))
            .p(px(6.))
            .rounded(px(10.))
            .child(
                div()
                    .relative()
                    .group("picture-map")
                    .w(px(mw as f32))
                    .h(px(mh as f32))
                    .bg(t.canvas)
                    .overflow_hidden()
                    .cursor(CursorStyle::Crosshair)
                    .child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |area, _, w, cx| {
                                if let Some(s) = tab(cx, id).text() {
                                    if let Some(image) = s.vector.overview() {
                                        let rotation =
                                            affine::Rotation::new(s.vector.free_angle_deg);
                                        let dim = image.size(0);
                                        let b = rotation
                                            .source(
                                                Rect {
                                                    x: 0.,
                                                    y: 0.,
                                                    w: mw,
                                                    h: mh,
                                                },
                                                (dim.width.0 as f64, dim.height.0 as f64),
                                            )
                                            .bounds(area.origin);
                                        let opts = rotation.options(
                                            area.center(),
                                            w.scale_factor(),
                                            sampling,
                                        );
                                        let _ = w.paint_image_with_options(
                                            b,
                                            b,
                                            Default::default(),
                                            image.clone(),
                                            0,
                                            false,
                                            opts,
                                        );
                                    }
                                    return;
                                }
                                for (path, b) in &layout {
                                    raster::paint(
                                        id,
                                        path,
                                        Rect {
                                            x: (b.x - r.x) * f,
                                            y: (b.y - r.y) * f,
                                            w: b.w * f,
                                            h: b.h * f,
                                        },
                                        area,
                                        None,
                                        w,
                                        cx,
                                    );
                                }
                            },
                        )
                        .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(l as f32))
                            .top(px(top as f32))
                            .w(px(bw.max(2.) as f32))
                            .h(px(bh.max(2.) as f32))
                            .bg(gpui::Rgba {
                                a: if held { 0.36 } else { 0.15 },
                                ..t.accent
                            })
                            .group_hover("picture-map", move |d| {
                                d.bg(gpui::Rgba {
                                    a: if held { 0.36 } else { 0.24 },
                                    ..t.accent
                                })
                            })
                            .border_2()
                            .border_color(t.accent)
                            .shadow_sm()
                            .cursor(if matches!(self.drag, Some(Drag::Picture(Grab::Map(..)))) {
                                CursorStyle::ClosedHand
                            } else {
                                CursorStyle::OpenHand
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                            let (x, y) = xy(e.position);
                            let (dx, dy) = (x - left - l - bw / 2., y - up - top - bh / 2.);
                            let off = if dx.abs() <= bw / 2. && dy.abs() <= bh / 2. {
                                (dx, dy)
                            } else {
                                (0., 0.)
                            };
                            let grab = Grab::Map(id, m, off);
                            this.drag = Some(Drag::Picture(grab));
                            this.picture_drag(grab, e.position, w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
    }

    pub fn picture_body(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
        frame: &mut anim::Frame,
    ) -> Div {
        // 详情面板由右键子菜单打开，异步读取结束前仍需识别同一张原件。
        if !matches!(
            self.modal,
            Modal::Bars(_) | Modal::PictureMenu(Tool::Details, _)
        ) {
            pic_mut(cx, id).menu_hit = None;
        }
        let t = theme(cx);
        zoom::ensure_policy(id, cx);
        let prefs = &prefs(cx).pictures;
        let previous = &pic(cx, id).prefs;
        if previous != prefs {
            let rescan = previous.sort != prefs.sort || previous.descending != prefs.descending;
            let prefs = prefs.clone();
            if previous.color_target != prefs.color_target {
                raster::clear(id, cx);
            }
            let p = pic_mut(cx, id);
            if p.prefs.classic_bar != prefs.classic_bar {
                p.bar_folded = false;
            }
            p.prefs = prefs;
            if rescan {
                self.refresh_folder(id, w, cx);
            }
        }
        // 标签可拆到另一扇窗口；用新宿主的可见性接力。
        let hidden = !app(cx).isolated() && !w.is_visible();
        // 新增分栏不一定切换焦点，也需要从后台缓存接回画面。
        if pic(cx, id).parked_at.is_some() {
            super::resume(id, cx);
        }
        pic_mut(cx, id).set_window_hidden(hidden);
        // 前一帧的 paint 已确认中间组上屏；此处才允许准备第二组。
        let p = pic(cx, id);
        if p.turns.pending()
            && !p.turns.preparing()
            && !hidden
            && (self.nav.reading() == Some(id)
                || self
                    .split
                    .as_ref()
                    .is_some_and(|s| s.visible_ids().any(|i| i == id)))
            && self.modal == Modal::None
        {
            self.prepare_turn(id, w, cx);
        }
        // 滚轮维持原有节拍。拖条跨页间歇不启动原图，按住停稳才升档，
        // 抢跑只借空闲的快览槽；MouseUp 在输入回调里直接恢复正常调度。
        let dragging = matches!(self.drag, Some(Drag::Picture(Grab::Strip(tab, ..))) if tab == id);
        if dragging {
            self.flush_strip(id, frame.now, w, cx);
        } else {
            pic_mut(cx, id).strip = None;
        }
        let p = pic(cx, id);
        let until = p
            .strip
            .as_ref()
            .map(turn::StripIntent::deadline)
            .or_else(|| p.turns.deadline());
        let scrubbing = until.is_some_and(|at| frame.now < at);
        raster::sync(id, self.split.is_none() && !dragging, scrubbing, cx);
        layers::sync(id, cx);
        self.slide_tick(id, w, cx);
        let classic = self.hud_visible(cx) && pic(cx, id).prefs.classic_bar;
        let p = pic_mut(cx, id);
        let counter = p.counter_at.map(|at| at + Duration::from_millis(100));
        if counter.is_some_and(|at| at <= frame.now) {
            p.counter_at = None;
        }
        let online_wait = p.network_pages()
            && p.visible().iter().any(|k| {
                let a = &p.assets[k];
                a.preview.is_none() && a.error.is_none()
            });
        let network = online_wait
            .then_some(p.last_jump)
            .flatten()
            .map(|t| t + Duration::from_millis(180));
        let preheat = p
            .prefs
            .hover_thumbnail
            .then_some(p.last_jump)
            .flatten()
            .map(|at| at + Duration::from_millis(145));
        if !p.prefs.show_boundary_hint {
            p.boundary = BoundaryHint::Off;
        }
        let (boundary, fade) = p.boundary.display(frame.now, frame.reduced, w);
        let deadline = [until, counter, network, preheat, fade]
            .into_iter()
            .flatten()
            .filter(|t| *t > frame.now)
            .min();
        Self::picture_wake(id, deadline, cx);
        let p = pic_mut(cx, id);
        let folded = p.bar_folded;
        let bar_height = if self.split.is_none() {
            self.chrome.reader.bottom
        } else if classic {
            // 分栏没有全窗 reader.bottom 占位；按照本栏自己的折叠动画让出相机高度。
            54. * p.bar_fraction(false) * self.frame.open()
        } else {
            0.
        };
        let open = bar_height / 54.;
        if !classic || !folded {
            p.handle_near = false;
            p.handle_alpha = Default::default();
        }
        let handle = p.handle_alpha.to(f32::from(p.handle_near), 135, frame);
        // 布局、相机和可点击区域共享同一进度，避免工具栏收完以后画面又跳一次。

        let origin = self.pane_left(id);
        let sidebar = self.chrome.drawer_width();
        let width = self.content_width(id, w, cx);
        let p = pic(cx, id);
        let (layers_w, film_h, gap) = if self.app_fullscreen() {
            (0., 0., 0.)
        } else if self.split.is_none() {
            let r = self.chrome.reader;
            (r.layers, r.film, r.film_gap)
        } else {
            let room = (self.pane_height(id, w, cx) - bar_height - 1.).max(0.);
            let open = self.frame.open();
            let gap = (p.film_gap(false) * open).min(room);
            (
                p.layer_width(width, false) * open,
                (p.film_height(false) * open).min(room - gap),
                gap,
            )
        };
        let sw = (width - layers_w).max(1.);
        let film = self.filmstrip(id, sw, film_h, frame, cx);
        let (timeline, track_h) = self.picture_timeline(id, sw, cx);
        let top = self.pane_top(id, cx) + track_h;
        let sh = (self.pane_height(id, w, cx) - track_h - bar_height - film_h - gap).max(1.);
        let p = pic_mut(cx, id);
        let mut parts = vec![];
        let mut errors = vec![];
        let mut failures = vec![];
        for (offset, path) in p.visible().iter().enumerate() {
            let a = &p.assets[path];
            if let Some(e) = &a.display().error {
                if p.online() && !e.is::<asakoview_image::DecodeIssue>() {
                    // 错误卡绑定具体页，RTL 只改变画面顺序，不改变请求编号。
                    failures.push((p.index + offset, gallery::details(e), p.retry_wait(path)));
                    continue;
                }
                let issue = e.downcast_ref::<asakoview_image::DecodeIssue>();
                errors.push((
                    p.index + offset,
                    diagnostics::reason(e),
                    issue.map(|d| d.diagnostic()),
                    issue.is_some_and(|d| d.missing_extension()),
                ));
            }
            if let Some((iw, ih)) = a.display().size {
                let (w, h) = affine::Rotation::new(p.free_angle_deg).extent((iw as f64, ih as f64));
                parts.push((path.clone(), w, h));
            }
        }
        // 另一侧仍在读时不拿半组修改 Free 相机的中心，也不提前提交单侧错误。
        let waiting = p.visible().iter().any(|path| {
            let a = &p.assets[path];
            a.error.is_none()
                && (a.size.is_none() || (a.preview.is_none() && a.main_draft().is_none()))
        });
        let holding = waiting && p.can_hold(w.scale_factor());
        if waiting {
            parts.clear();
            errors.clear();
            failures.clear();
        }
        if p.right_to_left() {
            parts.reverse();
        }
        let height = parts.iter().map(|s| s.2).fold(0f64, f64::max);
        // 双页模式统一按最高页等高排版，与无边框贴图和纵横比计算保持一致，
        // 避免两张纵横比相近但分辨率悬殊的图片并排时小图缩成一小块。
        let width: f64 = if parts.len() > 1 && height > 0. {
            parts.iter().map(|s| s.1 * height / s.2.max(1.)).sum()
        } else {
            parts.iter().map(|s| s.1).sum()
        };
        let c = &mut p.camera;
        // 手势用全窗口坐标，而相机和图块使用画布局部坐标。记录同一帧的原点，
        // 文件树展开、动图播放条入场和 DPI 变化时仍能保持光标对应的图像像素。
        c.origin = ((origin + sidebar) as f64, top as f64);
        let mut layout = vec![];
        c.confined = p.prefs.confined;
        if c.confined {
            c.constrain();
        }
        let projection = self.frame.projection(id);
        if self.frame.bare && !self.frame.moving() && height > 0. {
            // 贴图模式直接使用客户区，忽略适应边距和临时平移。
            // 双页等高排版；末端对齐整窗，不将像素取整误差留作一条底色。
            // 记录贴图真实显示倍率而非进入前的旧相机。恢复工具栏只改变可见范围，
            // 不再把图片缩回适页大小。双页以最高一页为正常浏览的倍率基准。
            c.mode = Fit::Free;
            c.chase = None;
            c.dpi = w.scale_factor() as f64;
            c.zoom = sh as f64 * c.dpi / height;
            c.extent = (width, height);
            c.center = (width * 0.5, height * 0.5);
            c.screen = (sw as f64, sh as f64);
            let ratio: f64 = parts.iter().map(|(_, iw, ih)| iw / ih).sum();
            let mut left = 0.;
            let count = parts.len();
            for (index, (path, iw, ih)) in parts.into_iter().enumerate() {
                let right = if index + 1 == count {
                    sw as f64
                } else {
                    left + sw as f64 * (iw / ih) / ratio
                };
                let b = Rect {
                    x: left,
                    y: 0.,
                    w: right - left,
                    h: sh as f64,
                };
                left = right;
                layout.push((path, b));
            }
        } else if height > 0. {
            if let Some((_, (x, y, h))) = projection {
                // 同一投影锚点跟随客户区四边收缩。退出时没有进入投影，直接沿用
                // 贴图末帧的 Free 倍率；触边只能缩小可视范围，不能缩回适页。
                c.chase = None;
                c.mode = Fit::Free;
                c.dpi = w.scale_factor() as f64;
                c.zoom = h * c.dpi / height;
                c.extent = (width, height);
                c.screen = (sw as f64, sh as f64);
                c.center = (
                    (sw as f64 * 0.5 - x) / c.factor(),
                    (sh as f64 * 0.5 - y) / c.factor(),
                );
            }
            c.arrange(
                (width, height),
                (sw as f64, sh as f64),
                w.scale_factor() as f64,
                !self.app_fullscreen() && p.prefs.fit_margin,
            );
            c.sample(frame.now);
            if c.chase.is_some() {
                w.request_animation_frame();
            }
            // 联动分栏必须在同一帧对齐，保持直接映射；小地图和画布共用布局。
            let center = if !frame.reduced
                && self.split.is_none()
                && matches!(self.drag, Some(Drag::Picture(Grab::Pan(..))))
                && let Some(center) = self.pan_samples.at(frame.now)
            {
                w.request_animation_frame();
                center
            } else {
                c.center
            };
            let mut r = c.rect_at(center);
            let equal_height = parts.len() > 1 && height > 0.;
            for (path, iw, ih) in parts {
                let (dw, dh) = if equal_height {
                    (iw * height / ih.max(1.), height)
                } else {
                    (iw, ih)
                };
                let b = Rect {
                    x: r.x,
                    y: r.y + (height - dh) * c.factor() / 2.,
                    w: dw * c.factor(),
                    h: dh * c.factor(),
                };
                r.x += b.w;
                layout.push((path, b));
            }
        }
        let show_map = !self.app_fullscreen()
            && !holding
            && self.split.is_none()
            && !self.frame.bare
            && !layout.is_empty()
            && p.prefs.minimap
            && (c.rect().w > sw as f64 + 1. || c.rect().h > sh as f64 + 1.)
            && sw > 400.
            && sh > 230.;
        let ground = (!self.frame.transparent).then_some(p.prefs.ground);
        let map = show_map.then(|| self.picture_map(id, layout.clone(), cx));
        let busy = waiting && !holding;
        let body = col().flex_1().w_full().min_h_0();
        let mut surface = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .cursor(if matches!(self.drag, Some(Drag::Picture(_))) {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::picture_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::picture_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu))
            .on_scroll(cx.listener(Self::picture_scroll))
            .on_pinch(cx.listener(move |this, e: &gpui::PinchEvent, _, cx| {
                if e.phase == gpui::TouchPhase::Moved {
                    let (x, y) = xy(e.position);
                    let c = camera_mut(tab_mut(cx, id));
                    c.wheel(1. + e.delta as f64, (x - c.origin.0, y - c.origin.1), true);
                    this.manual_zoom(id, cx);
                    if this.split.is_some() {
                        this.pulse_tab(id, cx);
                    }
                    cx.notify();
                }
            }))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |area, _, w, cx| {
                        if let Some(ground) = ground {
                            paint_view_ground(ground, area, w, t, cx);
                        }
                        if classic && folded {
                            track_handle(id, area, w);
                        }
                        raster::present(id, layout, waiting, area, w, cx);
                    },
                )
                .size_full(),
            );
        if let Some(message) = pic(cx, id).visible().iter().find_map(|k| {
            let a = pic(cx, id).assets.get(k)?;
            a.color.warning
        }) {
            surface = surface.child(
                div()
                    .absolute()
                    .top(px(10.))
                    .left(px(10.))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(t.surface)
                    .text_color(t.accent)
                    .child(message),
            );
        }
        // 双页只到了一半，或还在展示上一帧时也应能分辨正在加载哪一页。
        // 仅慢请求显示角标，翻过缓存页、快速拖动时不闪烁，也不常驻刷新计时器。
        let p = pic(cx, id);
        // 滚轮切页时即便底栏已隐藏，也要让用户看见目标页码。拖动优先沿用轨道上的随鼠浮标。
        if holding
            && !dragging
            && !p.network_pages()
            && (p.turns.pending() || p.counter_at.is_some())
        {
            surface = surface.child(
                row()
                    .absolute()
                    .bottom(px(38.))
                    .w_full()
                    .justify_center()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(t.elevated)
                            .text_color(t.accent)
                            .child(track::label(p.index, p.files.len(), p.paired(p.index))),
                    ),
            );
        }
        if waiting
            && !busy
            && p.network_pages()
            && !scrubbing
            && network.is_none_or(|at| frame.now >= at)
        {
            let missing = p
                .visible()
                .iter()
                .position(|path| p.assets[path].preview.is_none())
                .unwrap_or_default();
            surface = surface.child(
                row()
                    .absolute()
                    .top(px(12.))
                    .right(px(12.))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(t.surface)
                    .text_color(t.muted)
                    .child(trf!("第 {} 页", p.index + missing + 1))
                    .child(" · ")
                    .child(tr("正在加载网络图片…")),
            );
        }
        // 同一跨页可有不同的失败原因和冷却时限，分别显示和重试。不覆盖健康页中央。
        let mut wake = None;
        if !failures.is_empty() {
            use asakoview_plugin::GalleryCode;
            let mut cards = col().gap_2().max_w(px((sw - 24.).clamp(1., 460.)));
            for (page, failure, wait) in failures {
                let login = failure.login_available.unwrap_or(matches!(
                    failure.code,
                    GalleryCode::ChallengeRequired | GalleryCode::LoginRequired
                )) && p.login_view(&app(cx).mods).is_some();
                let mut actions = row().gap_3().justify_center().pt_2();
                if wait.is_zero() {
                    actions = actions.child(
                        row()
                            .id(("retry-gallery", page))
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(t.accent)
                            .hover(move |s| s.bg(t.soft).underline())
                            .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                            .child(tr("点击重试"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                gallery::reload(id, Some(page), cx);
                                cx.notify();
                            })),
                    );
                } else {
                    let (secs, delay) = gallery::countdown(wait);
                    wake = Some(wake.map_or(delay, |d: Duration| d.min(delay)));
                    actions = actions.child(trf!("{} 秒后可重试", secs));
                }
                if login {
                    actions = actions.child(
                        row()
                            .id(("gallery-login", page))
                            .cursor_pointer()
                            .text_color(t.accent)
                            .hover(move |s| s.bg(t.soft).underline())
                            .child(tr("返回扩展登录"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                // 重新验证归属和激活代，防止扩展重扫后旧下标指向另一插件。
                                if let Some((i, j)) = pic(cx, id).login_view(&app(cx).mods) {
                                    this.act(Cmd::OpenView(i, j), w, cx);
                                }
                            })),
                    );
                }
                cards = cards.child(
                    panel(t)
                        .px_4()
                        .py_3()
                        .child(div().text_color(t.accent).child(trf!("第 {} 页", page + 1)))
                        .child(div().pt_1().child(gallery::message(failure.code)))
                        .child(actions),
                );
            }
            surface = surface.child(
                row()
                    .absolute()
                    .w_full()
                    .justify_center()
                    .when(height > 0., |r| r.bottom(px(12.)))
                    .when(height == 0., |r| r.inset_0())
                    .child(cards),
            );
        }

        if busy || !errors.is_empty() {
            let mut cards = col().gap_2().max_w(px(sw.min(490.)));
            if busy {
                cards = cards.child(panel(t).px_5().py_3().text_color(t.muted).child(
                    if p.network_pages() {
                        tr("正在加载网络图片…")
                    } else {
                        tr("正在打开图片…")
                    },
                ));
            }
            // 每张错误卡只引用自己的脱敏字段，不复制路径、底层报错或另一页的结果。
            for (page, reason, report, missing) in errors {
                let mut actions = row().gap_1().flex_wrap();
                if let Some(text) = report {
                    actions = actions.child(
                        controls::chip(format!("diagnostic-{page}"), tr("复制诊断信息"), true, t)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                state(cx).next_copy();
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    text.clone(),
                                ));
                                v.notify(tr("已复制"), cx);
                            })),
                    );
                }
                if missing {
                    actions = actions.child(
                        controls::chip(
                            format!("codecs-{page}"),
                            tr("获取 Windows 图像扩展"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.act(Cmd::Components, w, cx))),
                    );
                }
                cards = cards.child(
                    panel(t)
                        .px_4()
                        .py_3()
                        .gap_2()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_color(t.muted)
                                .child(trf!("{}　·　F5 重试", trf!("第 {} 页", page + 1))),
                        )
                        .child(reason)
                        .child(actions),
                );
            }
            surface = surface.child(row().absolute().inset_0().justify_center().child(cards));
        }
        if p.online() {
            gallery::tick(id, wake, cx);
        }
        if classic && folded && open < 0.2 && handle > 0. {
            // 只有可见的 68×26 按钮响应点击；底边其它位置仍是完整画布。
            surface = surface.child(
                row()
                    .id(("expand-image-hud", id))
                    .absolute()
                    .left(px((sw - 68.) * 0.5))
                    .bottom(px(6. + handle * 7.))
                    .w(px(68.))
                    .h(px(26.))
                    .rounded_full()
                    .justify_center()
                    .shadow_md()
                    .border_1()
                    .border_color(t.line)
                    .bg(t.elevated)
                    .cursor_pointer()
                    .opacity(handle)
                    .hover(move |s| s.bg(t.soft))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .child(icon("up", 17.).text_color(t.accent))
                    .tooltip(|_, cx| cx.new(|_| Tip::action(tr("展开底栏"))).into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        pic_mut(cx, id).bar_folded = false;
                        cx.notify();
                    })),
            );
        }
        if !self.app_fullscreen()
            && !self.frame.bare
            && sw > 180.
            && sh > 110.
            && pic(cx, id).files.len() > 1
        {
            let rtl = pic(cx, id).right_to_left();
            for left in [true, false] {
                let forward = left == rtl;
                let key = if left { "edge-left" } else { "edge-right" };
                surface = surface.child(
                    row()
                        .absolute()
                        .top(gpui::relative(0.25))
                        .h(gpui::relative(0.5))
                        .when(left, |b| b.left_0())
                        .when(!left, |b| b.right_0())
                        .w(px(56.))
                        .justify_center()
                        .group(key)
                        .child(
                            row()
                                .id((key, id))
                                .size(px(34.))
                                .rounded_full()
                                .justify_center()
                                // SVG 不继承父级文字色。按压仍用深底，浅色强调色也不会吞掉白箭头。
                                .bg(rgba(0x111820b8))
                                .border_1()
                                .border_color(rgba(0xffffff28))
                                .opacity(0.)
                                .group_hover(key, |s| s.opacity(0.92))
                                .cursor_pointer()
                                .hover(|s| {
                                    s.opacity(1.)
                                        .bg(rgba(0x111820de))
                                        .border_color(rgba(0xffffff42))
                                })
                                .active(|s| s.bg(rgba(0x080e16f5)).border_color(rgba(0xffffff70)))
                                .child(
                                    icon(if left { "prev" } else { "next" }, 19.)
                                        .text_color(rgb(0xffffff)),
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.act(if forward { Cmd::Next } else { Cmd::Prev }, w, cx)
                                })),
                        ),
                );
            }
        }
        let mut picture = col()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(timeline)
            .child(surface.children(map).children(boundary))
            .children(film)
            .when(gap > 0., |b| {
                b.child(div().flex_none().h(px(gap)).bg(t.canvas))
            });
        if bar_height > 0. {
            picture = picture.child(
                col()
                    .h(px(bar_height))
                    .w_full()
                    .flex_none()
                    .overflow_hidden()
                    .relative()
                    .child(self.picture_hud(id, sw, cx).opacity(open))
                    .when(!classic || folded, |d| {
                        d.child(div().absolute().inset_0().occlude())
                    }),
            );
        }
        body.child(
            row()
                .flex_1()
                .min_h_0()
                .w_full()
                .when(sidebar > 0., |b| b.child(self.tree_panel(id, cx)))
                .child(picture)
                .children(self.layer_panel(id, layers_w, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_linked_cameras_keep_relative_pan_and_zoom() {
        let mut c = Camera::default();
        c.arrange((2000., 1000.), (400., 300.), 1., false);
        c.absolute(1.);
        c.follow(0.1, -0.2, 1.5);
        assert_eq!(c.center, (1200., 300.));
        assert_eq!(c.zoom, 1.5);
    }
    #[test]
    fn full_width_handle_tracks_canvas_with_hysteresis() {
        let b = Bounds::new(point(px(241.), px(78.)), size(px(1300.), px(840.)));
        for x in [241., 891., 1540.] {
            let at = |d| point(px(x), b.bottom() - px(d));
            assert!(near_bottom(b, at(56.), false));
            assert!(!near_bottom(b, at(57.), false));
            assert!(near_bottom(b, at(84.), true));
            assert!(!near_bottom(b, at(85.), true));
            assert!(!near_bottom(b, at(-1.), true));
        }
        assert!(!near_bottom(b, point(px(240.), b.bottom() - px(1.)), true));
    }

    #[test]
    fn fit_reacts_to_margin_alone_without_stretching() {
        for dpi in [1., 1.25, 1.5, 2.] {
            for extent in [(8000., 4500.), (453., 640.), (16., 16.)] {
                let mut c = Camera::default();
                for width in [false, true] {
                    c.fit(width);
                    for (margin, inset) in [(false, 0.), (true, 8.), (false, 0.)] {
                        c.arrange(extent, (1301., 753.), dpi, margin);
                        let r = c.rect();
                        assert!((r.w / r.h - extent.0 / extent.1).abs() < 1e-8);
                        let gap = if width { r.x } else { r.x.min(r.y) };
                        assert!((gap - inset).abs() < 1e-8);
                        assert!((r.w + 2. * r.x - 1301.).abs() < 1e-8);
                    }
                }
            }
        }
    }

    #[test]
    fn free_pan_and_return_to_bounds() {
        let mut c = Camera::default();
        c.arrange((600., 400.), (1000., 800.), 1., false);
        c.absolute(1.);
        c.center = (-100., 900.);
        c.constrain();
        assert_eq!(c.center, (-100., 900.));
        c.confined = true;
        c.constrain();
        assert_eq!(c.center, (300., 200.));
    }
    #[test]
    fn actual_before_decode_survives_first_layout() {
        let mut c = Camera::default();
        c.absolute(1.);
        c.arrange((8471., 4320.), (900., 720.), 2., false);
        assert_eq!(c.zoom, 1.);
        assert_eq!(c.center, (4235.5, 2160.));
    }
    #[test]
    fn rotation_and_file_switch_have_independent_zoom_policies() {
        let defaults = PicturePrefs::default();
        assert!(defaults.classic_bar);
        assert_eq!(defaults.window_grip, WindowGrip::Middle);
        let mut c = Camera::default();
        c.arrange((900., 500.), (600., 480.), 2., false);
        c.absolute(2.5);
        c.change_image(defaults.keep_rotation_zoom);
        c.arrange((500., 900.), (600., 480.), 2., false);
        assert_eq!((c.zoom, c.center), (2.5, (250., 450.)));
        c.change_image(defaults.keep_file_zoom);
        c.arrange((2400., 1200.), (600., 480.), 2., false);
        assert!(c.zoom < 1.);
        c.absolute(3.25);
        c.change_image(true);
        c.change_image(true);
        c.arrange((2800., 1200.), (600., 480.), 1., false);
        assert_eq!(c.zoom, 3.25);
    }
    #[test]
    fn cursor_anchor_and_actual_pixels() {
        let mut c = Camera::default();
        c.arrange((11555., 6500.), (1280., 720.), 1.5, false);
        c.absolute(1.);
        assert_eq!(c.rect().w * 1.5, 11555.);
        let cursor = (530., 202.);
        let before = c.center.0 + (cursor.0 - c.mid().0) / c.factor();
        c.anchored(17., cursor);
        assert!((before - c.center.0 - (cursor.0 - c.mid().0) / c.factor()).abs() < 0.0001);
        c.fit(true);
        assert!((c.rect().w - 1280.).abs() < 0.001);
        c.fit(false);
        assert!(c.rect().h <= 720.01);
    }
}

#[test]
fn inspect_uses_mode_and_current_preference() {
    use DoubleClickReturn::*;
    let mut c = Camera::default();
    c.arrange((1000., 1200.), (500., 300.), 2., false);
    let at = (120., 90.);
    c.fit(true);
    assert_eq!(c.zoom, 1.);
    c.inspect(at, Previous);
    assert_eq!(c.mode, Fit::Actual);
    c.inspect(at, PicturePrefs::default().double_click_return);
    assert_eq!(c.mode, Fit::Page);
    let before = c.rect();
    c.inspect(at, FitWidth);
    let after = c.rect();
    assert!(((at.0 - before.x) / before.w - (at.0 - after.x) / after.w).abs() < 1e-8);
    c.inspect(at, FitWidth);
    assert_eq!(c.mode, Fit::Width);
    c.actual(None);
    c.inspect(at, Previous);
    assert_eq!(c.mode, Fit::Page);
    c.inspect(at, Previous);
    c.step(1.75, true);
    c.inspect(at, Previous);
    assert_eq!((c.mode, c.zoom), (Fit::Actual, 1.));
    c.inspect(at, Previous);
    assert_eq!((c.mode, c.zoom), (Fit::Free, 1.75));
}

#[test]
fn inspect_click_pairs_pan_and_return() {
    for counts in [[1, 2, 1, 2], [1, 2, 3, 4]] {
        let mut clicks = CanvasClicks::default();
        let mut c = Camera::default();
        c.arrange((1500., 1200.), (500., 300.), 1.5, false);
        c.fit(true);
        for (i, n) in counts.into_iter().enumerate() {
            clicks.capture();
            let mut click = clicks.begin(1, 2, MouseButton::Left, n);
            assert!(!click.moved(point(px(2.), px(1.))));
            if clicks.finish(click) {
                c.inspect((40., 20.), DoubleClickReturn::Previous);
            }
            assert_eq!(
                c.mode,
                [Fit::Width, Fit::Actual, Fit::Actual, Fit::Width][i]
            );
        }
        c.absolute(1.75);
        c.center = (220., 330.);
        c.inspect((100., 100.), DoubleClickReturn::Previous);
        c.center = (400., 500.);
        c.inspect((100., 100.), DoubleClickReturn::Previous);
        assert_eq!((c.zoom, c.center), (1.75, (220., 330.)));
        let mut pan = clicks.begin(1, 2, MouseButton::Left, 1);
        assert!(pan.moved(point(px(5.), px(0.))));
        assert!(pan.moved(Point::default()));
        assert!(!clicks.finish(pan));
        clicks.capture();
        let one = clicks.begin(1, 2, MouseButton::Left, 1);
        assert!(!clicks.finish(one));
        clicks.capture(); // 遮罩吃掉本次按下
        clicks.capture();
        assert!(!clicks.begin(1, 2, MouseButton::Left, 3).pair);
    }
}
