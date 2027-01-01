//! 图片会话与 PDF 共享标签生命周期，但文件夹并不是一本固定页数的 PDF。
//! 路径才是缓存、排序和重扫时的身份；下标仅用于定位，不能让旧解码结果串到新图。
use super::*;
use asakoview_core::config::{
    ColorTarget, DoubleClickReturn, PicturePrefs, PictureSort, PictureZoomMode, PictureZoomScope,
    WindowGrip,
};
use gpui::{MouseDownEvent, ScrollDelta, ScrollEvent};
mod clipboard;
mod color;
mod editor;
mod external;
pub(crate) use editor::{EditRequest, NameField, prepare_edit};
pub(crate) use external::edit_keys;
mod folder;
mod rename_file;
pub(crate) use rename_file::{finish_move, prepare_move};
mod gallery;
pub(crate) use folder::natural_cmp;
pub(crate) use gallery::{release_online, revoke_stale};
mod gps;
pub(crate) mod map;
mod tools;
use tools::Slides;
pub use tools::Tool;
mod controls;
pub(crate) use controls::chip;
mod sampling;
type Cx<'a> = Context<'a, WorkspaceWindow>;
mod affine;
mod filmstrip;
mod layers;
mod playback;
mod recycle;
pub(crate) mod rotate_dial;
mod thumb_service;
#[cfg(all(test, windows))]
mod viewer_tests;
pub(crate) use raster::cache::PictureCache;
pub(super) use raster::parked::{resume, trim_parked};
mod boundary;
mod raster;
mod timeline;
mod track;
mod turn;
pub(crate) use boundary::{BoundaryHint, PictureWake, wake_task};
pub(crate) use track::{Tracks, floating_span};
use turn::TurnSource;
mod view;
// 图片、SVG 双视图和 Markdown 灯箱共用同一份带采样保护边的棋盘纹理。
pub(crate) use view::{CanvasClicks, Vector, VectorView, paint_ground, paint_view_ground};
/// 经典菜单、选择器、批量拖放同一份扩展名判定；不改变文本打开路由。
pub(crate) fn candidate(path: &Path) -> bool {
    DocumentKind::from_path(path) == Some(DocumentKind::Image)
        || path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}
use view::Camera;
pub use view::Grab;

/// 先旋转，再按屏幕的水平、垂直轴镜像。每转 90° 交换两根镜像轴，
/// 使「先翻转后旋转」和直觉一致。动图、预览和原图层共用同一个快照。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Orientation {
    turns: u8,
    mirror_x: bool,
    mirror_y: bool,
}
#[test]
fn rotate_after_mirror_uses_screen_axes() {
    let pixels =
        image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([(x + y * 3) as u8, 32, 255, 60]));
    let mut orientation = Orientation {
        mirror_x: true,
        ..Default::default()
    };
    let flipped = image::imageops::flip_horizontal(&pixels);
    orientation.turn(true);
    assert_eq!(
        orientation.apply(pixels.clone()),
        image::imageops::rotate90(&flipped)
    );
    orientation.turn(false);
    assert_eq!(orientation.apply(pixels), flipped);
}

#[test]
fn region_and_canvas_follow_the_same_screen_axes() {
    let pixels = image::RgbaImage::from_fn(5, 3, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
    for turns in 0..4 {
        for mirror_x in [false, true] {
            for mirror_y in [false, true] {
                let view = Orientation {
                    turns,
                    mirror_x,
                    mirror_y,
                };
                let mut img = image::DynamicImage::ImageRgba8(pixels.clone());
                img.apply_orientation(view.as_exif());
                assert_eq!(view.apply(pixels.clone()), img.into_rgba8());
            }
        }
    }
}

impl Orientation {
    fn turn(&mut self, clockwise: bool) {
        self.turns = (self.turns + if clockwise { 1 } else { 3 }) % 4;
        std::mem::swap(&mut self.mirror_x, &mut self.mirror_y);
    }
    /// 分块源需要在裁剪前反向推导矩形。垂直镜像等价于旋转半圈再水平镜像。
    fn as_exif(self) -> image::metadata::Orientation {
        use image::metadata::Orientation::*;
        match (
            (self.turns + 2 * u8::from(self.mirror_y)) % 4,
            self.mirror_x ^ self.mirror_y,
        ) {
            (0, false) => NoTransforms,
            (1, false) => Rotate90,
            (2, false) => Rotate180,
            (_, false) => Rotate270,
            (0, true) => FlipHorizontal,
            (1, true) => Rotate90FlipH,
            (2, true) => FlipVertical,
            (_, true) => Rotate270FlipH,
        }
    }
    fn apply(self, pixels: image::RgbaImage) -> image::RgbaImage {
        let mut out = asakoview_image::rotate(pixels, self.turns);
        if self.mirror_x {
            image::imageops::flip_horizontal_in_place(&mut out);
        }
        if self.mirror_y {
            image::imageops::flip_vertical_in_place(&mut out);
        }
        out
    }
}

pub struct Picture {
    pub path: PathBuf,
    pub files: Arc<Vec<PathBuf>>,
    // 插件交付的是有顺序的快照，可能跨目录甚至包含重复页，不参与目录重排。
    gallery: bool,
    // 带标题或归属的图集也在此保留元数据；只有真正发起 HTTPS 请求才创建连接池。
    network: Option<Box<gallery::Session>>,
    pub index: usize,
    list_revision: u64,
    #[cfg(feature = "smoke")]
    pub(crate) strip_test: Option<Box<smoke::strip::Metrics>>,
    // 仅 --smoke-strip 采样，退出时仍能读出最后一次实际画布提交。
    #[cfg(feature = "smoke")]
    pub(crate) strip_stats: Option<std::rc::Rc<std::cell::RefCell<smoke::StripStats>>>,
    pub editor: editor::Editor,
    // 每个标签独立保存收放状态。动画只随重绘采样，不另开常驻计时器。
    bar_open: anim::Tween,
    handle_near: bool,
    handle_alpha: anim::Tween,
    bar_folded: bool,
    camera: Camera,
    orientation: Orientation,
    // 直角快捷操作继续走已有方向快路，自由角度只在投影上叠加。
    free_angle_deg: f32,
    filmstrip: filmstrip::Strip,
    layers: layers::Panel,
    // 最小化是窗口状态，切换标签是会话状态。恢复窗口不能唤醒后台动图。
    parked_at: Option<Instant>,
    window_hidden: bool,
    prefs: PicturePrefs,
    pub(crate) spread: Spread,
    scan: Option<gpui::Task<()>>,
    assets: HashMap<PathBuf, raster::Asset>,
    presented: Option<Box<raster::PresentedSpread>>,
    // 右键按下时锁定屏幕对象，菜单打开期间异步解码仍可完成。
    menu_hit: Option<raster::Hit>,
    turns: turn::Turns,
    strip: Option<turn::StripIntent>,
    wake: Option<PictureWake>,
    boundary: BoundaryHint,
    counter_at: Option<Instant>,
    pub(super) slides: Slides,
    details: Option<tools::Details>,
    forward: bool,
    // 触控板/高精度滚轮一次可能只送来很小一部分行程。
    wheel: f64,
    last_wheel: Option<Instant>,
    last_jump: Option<Instant>,
}

fn pic(cx: &App, id: TabId) -> &Picture {
    tab(cx, id).picture().expect("图片会话")
}
fn pic_mut(cx: &mut App, id: TabId) -> &mut Picture {
    tab_mut(cx, id).picture_mut().expect("图片会话")
}
impl Spread {
    fn cycle(self, index: usize, len: usize, forward: bool, count: usize) -> usize {
        if self.mode == PageLayoutMode::Single {
            return cycle(index, len, 1, forward, count);
        }
        if !self.cover {
            return cycle(index, len, 2, forward, count);
        }
        // 虚拟组 0 只有封面，之后为 1+2、3+4……。拖条可落到组内任一页。
        let groups = 1 + (len - 1).div_ceil(2);
        let group = index.div_ceil(2);
        let next = cycle(group, groups, 1, forward, count);
        (next * 2).saturating_sub(1)
    }
}
#[test]
fn isolated_cover_cycles_in_both_directions() {
    let spread = Spread {
        mode: PageLayoutMode::Double,
        order: SpreadOrder::RightToLeft,
        cover: true,
    };
    for len in 1usize..=10 {
        let starts = std::iter::once(0)
            .chain((1..len).step_by(2))
            .collect::<Vec<_>>();
        for count in 1..=2 * starts.len() {
            let at = spread.cycle(0, len, true, count);
            assert_eq!(at, starts[count % starts.len()]);
            assert_eq!(spread.cycle(at, len, false, count), 0);
        }
    }
}
/// 按“组”循环，而不是把双页简单地加二取模：奇数张时最后一组只有一张。
/// 进度条或跳转允许落在任意一张；下一步先保留当前位置，跨过首尾才回到标准分组。
fn cycle(index: usize, len: usize, step: usize, forward: bool, count: usize) -> usize {
    let groups = len.div_ceil(step);
    if groups <= 1 {
        return 0;
    }
    if forward {
        let remaining = (len - 1 - index) / step;
        if count <= remaining {
            index + count * step
        } else {
            (count - remaining - 1) % groups * step
        }
    } else {
        let remaining = index.div_ceil(step);
        if count <= remaining {
            index.saturating_sub(count * step)
        } else {
            (groups - 1 - (count - remaining - 1) % groups) * step
        }
    }
}
#[test]
fn wrap_both_ways_including_odd_spreads() {
    for (len, step, last) in [
        (1, 1, 0),
        (1, 2, 0),
        (2, 2, 0),
        (5, 1, 4),
        (5, 2, 4),
        (6, 2, 4),
    ] {
        assert_eq!(cycle(last, len, step, true, 1), 0);
        assert_eq!(cycle(0, len, step, false, 1), last);
        assert_eq!(cycle(0, len, step, true, len.div_ceil(step)), 0);
    }
    assert_eq!(cycle(3, 5, 2, true, 1), 0);
    assert_eq!(cycle(1, 5, 2, false, 1), 0);
    assert_eq!(cycle(4, 5, 2, true, 2), 2);
    assert_eq!(cycle(0, 5, 2, false, 2), 2);
}
impl Picture {
    pub(crate) fn is_gallery(&self) -> bool {
        self.gallery
    }
    /// 双页和候场时使用右键按下时命中的页，而非已经变化的阅读位置。
    pub(crate) fn context_page(&self, path: Option<&Path>) -> Option<usize> {
        let path = path?;
        self.menu_hit
            .as_ref()
            .filter(|h| h.path == path)
            .map(|h| h.index + 1)
    }
    /// 打印只取本地已呈现的原图，不能用翻页队列中尚未画出的目标路径。
    /// 右键可指向双页的第二张；把同一命中对象的文件戳交给后台做变更检查。
    pub(crate) fn print_source(
        &self,
    ) -> Option<(PathBuf, Option<asakoview_image::edit::SourceStamp>)> {
        if self.online() || self.editor.active() {
            return None;
        }
        let hit = self
            .menu_hit
            .clone()
            .or_else(|| self.action_hit(Modal::None))?;
        Some((hit.path, hit.stamp))
    }
    /// 也记住播放器尚未创建时的可见性，避免后台完成索引后在隐藏窗口启动。
    pub fn set_window_hidden(&mut self, hidden: bool) {
        let hidden = hidden || self.parked_at.is_some();
        if self.window_hidden == hidden {
            return;
        }
        self.window_hidden = hidden;
        if hidden {
            self.slides.cancel();
        }
        for asset in self.assets.values_mut() {
            if hidden {
                asset.cancel_reduction();
            }
            if let Some(player) = asset.player.as_mut() {
                player.set_hidden(hidden);
            }
        }
    }
    /// 离线冒烟用已下载的编码字节填充冷缓存。解码、呈现和淘汰仍经正式工作集。
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_cached_page(&mut self, index: usize, bytes: Vec<u8>) {
        self.network
            .as_mut()
            .unwrap()
            .remember(&self.files[index], Arc::new(bytes));
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_state(&self) -> (bool, bool, bool) {
        let available = self
            .visible()
            .iter()
            .all(|path| self.assets.get(path).is_some_and(|a| a.size.is_some()));
        (available, self.double(), self.smoke_tile().is_some())
    }
    /// 不能只看页码或加载标志。快拖时上一幅可能仍在候场，检查真正交给画布的所有路径。
    #[cfg(feature = "smoke")]
    pub(crate) fn strip_frame(&self) -> (bool, bool) {
        let visible = self.visible();
        let shown = self
            .presented
            .as_ref()
            .is_some_and(|f| f.matches(self) && !f.draws.is_empty());
        (
            shown,
            shown
                && visible.iter().all(|path| {
                    let a = &self.assets[path];
                    a.ready || a.frame_only && self.smoke_readable()
                }),
        )
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_draws(&self) -> Vec<gpui::ImageId> {
        self.presented
            .iter()
            .flat_map(|f| f.draws.iter().map(|d| d.image.id))
            .collect()
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_plans(&self) -> Vec<asakoview_image::DisplayPlan> {
        self.visible()
            .iter()
            .filter_map(|k| self.assets.get(k).map(|a| a.plan))
            .collect()
    }
    pub fn failed(&self) -> bool {
        self.assets
            .get(&self.path)
            .is_some_and(|a| a.error.is_some())
    }
    pub fn clear_details(&mut self) {
        self.details = None;
    }
    pub fn zoom_percent(&self) -> f64 {
        self.camera.zoom * 100.
    }
    /// 双页按等高排版计算总宽；等两幅均解码出尺寸后才调整原生窗口。
    pub fn aspect(&self) -> Option<f64> {
        self.visible().iter().try_fold(0., |ratio, path| {
            let (w, h) = self.assets.get(path)?.display().size?;
            let (w, h) = affine::Rotation::new(self.free_angle_deg).extent((w as f64, h as f64));
            Some(ratio + w / h)
        })
    }
    pub(crate) fn classic_folded(&self) -> bool {
        self.bar_folded && !self.editor.active()
    }
    /// 仅在新建或显式恢复备份时读取初值。普通 prefs 刷新不得同步另一张图的开合状态。
    pub(crate) fn init_panels(&mut self, c: &PicturePrefs) {
        self.bar_folded = c.classic_bar_folded;
        self.bar_open = anim::Tween::at(f32::from(!self.bar_folded));
        self.filmstrip.open = c.filmstrip_open;
        self.filmstrip.reveal = anim::Tween::at(f32::from(self.filmstrip_open()));
        self.layers.open = c.layers_open;
        if self.editor.active() {
            self.editor.init_sidebar(c);
        }
    }
    fn double(&self) -> bool {
        self.spread.mode == PageLayoutMode::Double
    }
    fn right_to_left(&self) -> bool {
        self.double() && self.spread.order == SpreadOrder::RightToLeft
    }
    fn paired(&self, index: usize) -> bool {
        self.double() && !(self.spread.cover && index == 0)
    }
    fn visible(&self) -> &[PathBuf] {
        self.group(self.index)
    }
    fn group(&self, index: usize) -> &[PathBuf] {
        let n = if self.paired(index) { 2 } else { 1 };
        &self.files[index..(index + n).min(self.files.len())]
    }
    /// 只读快照与底部轨道取同一个预览起点；可点击性沿用实际循环分组，
    /// 单张及仅有一组的双页不发送原地翻图命令，也不把动画帧计作图片。
    pub(crate) fn toolbar_pages(&self) -> Option<((usize, usize), usize, book_position::Turns)> {
        let total = self.files.len();
        if total == 0 || self.editor.active() {
            return None;
        }
        let i = self.indicator().min(total - 1);
        let last = (i + 1 + usize::from(self.paired(i))).min(total);
        let single_group = total == 1 || self.double() && !self.spread.cover && total == 2;
        let turns = book_position::Turns {
            rtl: self.right_to_left(),
            enabled: [false, true]
                .map(|forward| !single_group && self.neighbour(forward, 1) != self.index),
        };
        Some(((i + 1, last), total, turns))
    }
    pub(crate) fn indicator(&self) -> usize {
        self.strip.as_ref().map_or(self.index, |s| s.target)
    }
    pub(crate) fn neighbour(&self, forward: bool, count: usize) -> usize {
        self.spread
            .cycle(self.index, self.files.len(), forward, count)
    }
    // 重扫、删除、重排或移入后台时，旧输入和未提交的提示都不属于下一帧。
    fn reset_turns(&mut self) {
        self.turns = Default::default();
        self.strip = None;
        self.wake = None;
        self.boundary = BoundaryHint::Off;
    }
    fn jump(&mut self, index: usize) {
        self.details = None;
        self.index = index;
        self.path = self.files[index].clone();
        self.last_jump = Some(Instant::now());
    }
}

pub fn retire(id: TabId, close: bool, w: Option<&mut Window>, cx: &mut App) {
    pic_mut(cx, id).slides.stop();
    if !close {
        raster::parked::park(id, cx);
        return;
    }
    raster::clear(id, cx);
    if let Some(mut entry) = state(cx).sessions.remove(&id)
        && let Some(p) = entry.picture_mut()
    {
        p.editor.release(w, cx);
    }
}

impl WorkspaceWindow {
    /// 沿用原生看图会话，只换掉“由目录生成书页”的步骤。绝不在 UI 线程逐页 stat
    /// 或预解码；个别缺页由原来的看图错误页处理，仍能继续翻阅其它页。
    pub fn open_gallery(
        &mut self,
        paths: Vec<String>,
        page: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let files: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        anyhow::ensure!(
            (1..=files.len()).contains(&page)
                && files.iter().all(|p| p.is_absolute()
                    && (DocumentKind::from_path(p) == Some(DocumentKind::Image)
                        || p.extension().is_some_and(|s| s.eq_ignore_ascii_case("svg")))),
            "open_gallery: expected absolute image paths and a valid page"
        );
        let index = page - 1;
        let id = self.create_picture(files[index].clone(), false, w, cx);
        let p = pic_mut(cx, id);
        p.files = Arc::new(files);
        p.index = index;
        p.gallery = true;
        self.attach(id, true, None, w, cx);
        Ok(())
    }

    pub fn add_picture(
        &mut self,
        path: PathBuf,
        activate: bool,
        recent: bool,
        destination: Option<tree::Destination>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.create_picture(path, recent, w, cx);
        if prefs(cx).restore_reading_position
            && let Some(spread) = Spread::saved(&app(cx).config, &pic(cx, id).path)
        {
            pic_mut(cx, id).spread = spread;
        }
        self.attach(id, activate, destination, w, cx);
        // 看图需要邻图；资源管理器直接进入编辑时等返回看图再扫描。
        self.refresh_folder(id, w, cx);
    }

    /// 点击把手和右键显式展开共用入口；悬浮栏的临时退场不走这里。
    pub(crate) fn fold_classic(&mut self, id: TabId, folded: bool, cx: &mut Context<Self>) {
        pic_mut(cx, id).bar_folded = folded;
        self.remember_panel("pictures.classic_bar_folded", folded, cx);
        cx.notify();
    }

    fn create_picture(
        &mut self,
        path: PathBuf,
        recent: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> TabId {
        let owner = cx.entity_id();
        let a = state(cx);
        a.next_id += 1;
        let id = a.next_id;
        if recent {
            a.recent(path.clone());
        }
        let prefs = &a.config.prefs(a.routing.scope(owner)).pictures;
        let mut session = Picture {
            files: Arc::new(vec![path.clone()]),
            gallery: false,
            network: None,
            path,
            index: 0,
            list_revision: 0,
            #[cfg(feature = "smoke")]
            strip_test: a.isolated().then(Box::default),
            #[cfg(feature = "smoke")]
            strip_stats: None,
            editor: Default::default(),
            bar_open: anim::Tween::at(1.),
            handle_near: false,
            handle_alpha: Default::default(),
            bar_folded: false,
            camera: Default::default(),
            orientation: Orientation::default(),
            free_angle_deg: 0.,
            filmstrip: Default::default(),
            layers: Default::default(),
            parked_at: None,
            window_hidden: !w.is_visible() && !a.isolated(),
            prefs: prefs.clone(),
            spread: Spread {
                mode: prefs.layout,
                order: prefs.order,
                cover: prefs.cover_page,
            },
            scan: None,
            assets: Default::default(),
            presented: None,
            menu_hit: None,
            turns: Default::default(),
            strip: None,
            wake: None,
            boundary: BoundaryHint::Off,
            counter_at: None,
            slides: Default::default(),
            details: None,
            forward: true,
            wheel: 0.,
            last_wheel: None,
            last_jump: None,
        };
        session.init_panels(prefs);
        a.sessions.insert(
            id,
            TabEntry {
                owner,
                tree: None,
                content: TabContent::Picture(session),
            },
        );
        id
    }

    fn seek_picture(
        &mut self,
        id: TabId,
        index: usize,
        forward: bool,
        source: TurnSource,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic_mut(cx, id);
        // 所有相对动作由发起端携带输入方向。原地松手不覆盖最后一次移动的方向。
        if index != p.index {
            p.forward = forward;
        }
        p.slides.cancel();
        p.turns = Default::default();
        self.move_picture(id, index, source, w, cx);
    }
    fn move_picture(
        &mut self,
        id: TabId,
        index: usize,
        source: TurnSource,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = pic_mut(cx, id);
        if index >= p.files.len() {
            return;
        }
        // 解码途中反向回到仍在显示的旧图不算翻图；拖条则以按下前的画面为准。
        let from = p.displayed_index();
        p.boundary = source.hint(
            p.prefs.show_boundary_hint,
            from,
            index,
            p.group(index).len(),
            p.files.len(),
        );
        if index == p.index {
            return;
        }
        p.jump(index);
        state(cx).open_document_zoom(id, true);
        self.gallery_event(id, asakoview_plugin::GalleryEventKind::GalleryProgress, cx);
        // 同步翻图的跟随栏不能覆盖焦点栏标题。
        if self.nav.active == Some(id) {
            w.set_window_title(&tab(cx, id).window_title());
            self.reveal = true;
        }
        cx.notify();
    }

    /// 只消费看图命令，设置弹窗里的 PDF 排版选项仍然走原先的分支。
    pub fn picture_command(
        &mut self,
        cmd: Cmd,
        old: Modal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Cmd::*;
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let Some(p) = tab(cx, id).picture() else {
            return false;
        };
        if old == Modal::Settings {
            return false;
        }
        if p.editor.active() {
            return matches!(
                cmd,
                Prev | Next
                    | Jump(_)
                    | Home
                    | End
                    | Fit(_)
                    | Scale(_)
                    | Zoom(_)
                    | Rotate
                    | Go
                    | Layout(_)
                    | Order(_)
                    | CoverPage
                    | Minimap
            );
        }
        match cmd {
            Copy => {
                self.copy_picture(id, p.action_hit(old), w, cx);
            }
            PictureEdit | PictureBatch | PictureExternal => {
                if p.online() {
                    self.notify(tr("在线图集为只读"), cx);
                    return true;
                }
                // 双页右键命中第二张时，独立窗口共享只读原件，不让原窗翻页、退出分栏或改变缩放。
                let hit = p.action_hit(old);
                let source = hit.as_ref().map_or(&p.path, |h| &h.path).clone();
                let index = hit
                    .as_ref()
                    .and_then(|h| {
                        if p.files.get(h.index) == Some(&h.path) {
                            Some(h.index)
                        } else {
                            p.files.iter().position(|path| path == &h.path)
                        }
                    })
                    .unwrap_or(p.index);
                if cmd == PictureExternal {
                    self.open_external_image(id, source, w, cx);
                } else if cmd == PictureBatch {
                    self.choose_batch(id, source, w, cx);
                } else if self.preferences(cx).edit_image_in_new_window || p.files[index] != source
                {
                    // 与原窗分离的只是历史和显示资源，包括大图在内都可共享原始无损源。
                    let shared = raster::share_preview(p, &source);
                    EditRequest::Viewer(source, shared).open(cx);
                } else {
                    if index != p.index {
                        self.seek_picture(id, index, index > p.index, TurnSource::Passive, w, cx);
                    }
                    self.start_picture_edit(id, w, cx);
                }
            }
            PictureReload => {
                self.tracks.reset();
                self.drag = None;
                let online = p.online();
                pic_mut(cx, id).camera.invalidate_image();
                if online {
                    gallery::reload(id, None, cx);
                } else {
                    raster::clear(id, cx);
                    self.refresh_folder(id, w, cx);
                }
            }
            Prev | Next => self.seek_picture(
                id,
                p.neighbour(cmd == Next, 1),
                cmd == Next,
                TurnSource::User,
                w,
                cx,
            ),
            Home => self.seek_picture(id, 0, false, TurnSource::User, w, cx),
            End => self.seek_picture(id, p.files.len() - 1, true, TurnSource::User, w, cx),
            Jump(i) => self.seek_picture(id, i, i > p.index, TurnSource::User, w, cx),
            Layout(_) | Order(_) | CoverPage => {
                let p = pic_mut(cx, id);
                p.spread.apply(cmd);
                p.camera.reset();
                p.reset_turns();
                p.slides.cancel();
                if !p.gallery {
                    let (spread, path) = (p.spread, p.path.clone());
                    if prefs(cx).restore_reading_position {
                        spread.remember(path, &mut state(cx).config);
                        app(cx).save();
                    }
                }
            }
            Minimap => {
                set_pref_leaf(cx, "pictures.minimap", !prefs(cx).pictures.minimap);
                app(cx).save();
                cx.refresh_windows();
            }
            Fit(_) | Zoom(1.) => self.choose_document_zoom(id, cmd, None, cx),
            Zoom(z) => pic_mut(cx, id).camera.absolute(z),
            Scale(factor) => {
                let instant = cx.reduce_motion() || prefs(cx).reduce_motion;
                pic_mut(cx, id).camera.step(factor, instant);
            }
            Rotate | PictureTool(Tool::Left | Tool::FlipX | Tool::FlipY) => {
                if cmd == PictureTool(Tool::Left) {
                    self.ui
                        .icons
                        .get_mut()
                        .kick(anim::IconId("toolbar", "turn-left", 0));
                }
                let delta = match cmd {
                    PictureTool(Tool::FlipX) => Orientation {
                        turns: 0,
                        mirror_x: true,
                        mirror_y: false,
                    },
                    PictureTool(Tool::FlipY) => Orientation {
                        turns: 0,
                        mirror_x: false,
                        mirror_y: true,
                    },
                    _ => Orientation {
                        turns: if cmd == Rotate { 1 } else { 3 },
                        mirror_x: false,
                        mirror_y: false,
                    },
                };
                {
                    let p = pic_mut(cx, id);
                    // 屏幕轴镜像与旋转交换次序时，连续角度也必须反号。
                    if matches!(cmd, PictureTool(Tool::FlipX | Tool::FlipY)) {
                        p.free_angle_deg = -p.free_angle_deg;
                    }
                    match cmd {
                        PictureTool(Tool::FlipX) => p.orientation.mirror_x ^= true,
                        PictureTool(Tool::FlipY) => p.orientation.mirror_y ^= true,
                        _ => p.orientation.turn(cmd == Rotate),
                    }
                }
                // 超大画布（Pyramid）原生支持按动态方向切块，原地旋转概览并保留金字塔，无需重新解码原件。
                layers::reorient(id, delta, cx);
                let p = pic_mut(cx, id);
                let rotating = matches!(cmd, Rotate | PictureTool(Tool::Left));
                p.camera
                    .change_image(!rotating || p.prefs.keep_rotation_zoom);
            }
            DismissHud if p.prefs.classic_bar && !self.app_fullscreen() => {
                self.fold_classic(id, true, cx);
            }
            PictureTool(tool) => {
                if tool == Tool::Details {
                    let hit = pic(cx, id).action_hit(old);
                    pic_mut(cx, id).menu_hit = hit;
                }
                self.use_picture_tool(id, tool, w, cx)
            }
            _ => return false,
        }
        if self.split.is_some() && matches!(cmd, Fit(_) | Zoom(_) | Scale(_)) {
            self.pulse_tab(id, cx);
        }
        true
    }
}
