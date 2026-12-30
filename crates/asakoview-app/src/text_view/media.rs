//! 行内、表格和查看器共用内容键。查看器只改变屏幕坐标，不触动列表、焦点或缓冲。
use super::*;
use config::{DoubleClickReturn, PictureGround};
use inline::Boxed;
use mm::{Content, Key, Metrics, Ready, Source};
#[cfg(all(test, windows))]
mod tests;

/// 复用窗口指针捕获，拖出控件仍能移动和松手。只改分栏视图，不写回文档。
#[derive(Clone, Copy)]
pub enum Grab {
    Pan {
        tab: TabId,
        at: usize,
        limit: (f32, f32),
        origin: Point<Pixels>,
        start: (f32, f32),
    },
    Height {
        tab: TabId,
        at: usize,
        origin: Pixels,
        height: f32,
        min: f32,
        max: f32,
    },
    Scroll {
        tab: TabId,
        at: usize,
        axis: gpui::Axis,
        drag: scrollbar::DragOffset,
    },
    Diagram {
        tab: TabId,
        at: usize,
        origin: Point<Pixels>,
        pan: Point<Pixels>,
    },
    Slider {
        tab: TabId,
        track: Bounds<Pixels>,
    },
}
impl Grab {
    pub fn apply(self, p: Point<Pixels>, cx: &mut Context<WorkspaceWindow>) {
        match self {
            Self::Pan {
                tab,
                at,
                limit,
                origin,
                start,
            } => {
                if let Some(s) = state(cx)
                    .sessions
                    .get_mut(&tab)
                    .and_then(TabEntry::text_mut)
                {
                    s.reading.pan(at, limit, start, p - origin);
                }
            }
            Self::Height {
                tab,
                at,
                origin,
                height,
                min,
                max,
            } => {
                if let Some(s) = state(cx)
                    .sessions
                    .get_mut(&tab)
                    .and_then(TabEntry::text_mut)
                {
                    s.reading.local.entry(at).or_default().code_height =
                        Some((height + f32::from(p.y - origin)).clamp(min, max));
                }
            }
            Self::Scroll {
                tab,
                at,
                axis,
                drag,
            } => {
                if let Some(s) = state(cx)
                    .sessions
                    .get_mut(&tab)
                    .and_then(TabEntry::text_mut)
                {
                    s.reading.brake(at);
                    let local = s.reading.local.entry(at).or_default();
                    drag.apply(local, axis, p);
                }
            }
            Self::Diagram {
                tab,
                at,
                origin,
                pan,
            } => {
                if let Some(s) = state(cx)
                    .sessions
                    .get_mut(&tab)
                    .and_then(TabEntry::text_mut)
                {
                    let diagram = &mut s.reading.local.entry(at).or_default().diagram;
                    diagram.pan = pan + (p - origin);
                    diagram.transition = None;
                }
            }
            Self::Slider { tab: id, track } => {
                if let Some(v) = viewer(cx, id) {
                    let fraction = ((p.x - track.left()) / track.size.width).clamp(0., 1.);
                    v.set_zoom(ViewerZoom::Free(2f32.powf(fraction * 8. - 4.)));
                    v.pan = Point::default();
                }
            }
        }
    }
}
fn slider(id: TabId, scale: f32, t: Theme, cx: &Context<WorkspaceWindow>) -> Div {
    let track = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let hit = track.clone();
    // 对数刻度让 1:1 正好位于中央，缩略和放大的拖动行程对称。
    let pct = ((scale.log2() + 4.) / 8.).clamp(0., 1.);
    row()
        .relative()
        .w(px(108.))
        .h(px(28.))
        .mx_2()
        .cursor(CursorStyle::ResizeLeftRight)
        .child(
            div().h(px(4.)).rounded_full().bg(t.line).w_full().child(
                div()
                    .rounded_full()
                    .size_full()
                    .w(gpui::relative(pct))
                    .bg(t.accent),
            ),
        )
        .child(
            div()
                .absolute()
                .left(px(108. * pct - 6.))
                .size(px(12.))
                .rounded_full()
                .bg(t.accent)
                .border_1()
                .border_color(t.elevated),
        )
        .child(
            gpui::canvas(|_, _, _| (), move |b, _, _, _| hit.set(b))
                .absolute()
                .inset_0(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let grab = Grab::Slider {
                    tab: id,
                    track: track.get(),
                };
                v.drag = Some(Drag::MarkdownMedia(grab));
                v.drag_button = MouseButton::Left;
                grab.apply(e.position, cx);
                cx.notify();
            }),
        )
}
#[derive(Clone)]
pub(super) struct Photo {
    pub bounds: Bounds<Pixels>,
    pub column: f32,
    pub align: md::HtmlAlign,
    pub link: Option<String>,
    pub loaded: bool,
    pub description: String,
}
#[derive(Clone)]
pub(super) struct Asset {
    pub photo: Option<Photo>,
    pub key: Key,
    pub raw: Range<usize>,
    pub copy: Arc<str>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ViewerZoom {
    Window,
    Width,
    Actual,
    Free(f32),
}
impl ViewerZoom {
    fn scale(self, m: Metrics, b: Bounds<Pixels>, turns: u8, dpi: f32, external: bool) -> f32 {
        let rotated = if turns % 2 == 1 {
            Metrics {
                width: m.height,
                height: m.width,
                depth: 0.,
            }
        } else {
            m
        };
        match self {
            // 适宽沿用灯箱的纸边，按旋转后的源像素宽计算；仅适窗限制小图放大。
            Self::Width => fit_width(rotated, b) * dpi,
            Self::Actual => 1.,
            Self::Free(z) => z,
            Self::Window => (fit(rotated, b) * dpi).min(if external { 1. } else { 2. * dpi }),
        }
    }
}

pub(super) struct Viewer {
    asset: Asset,
    // 只属于这一次灯箱会话，不改全局看图设置，也不写入复制出来的图片。
    ground: PictureGround,
    boundary: picture::BoundaryHint,
    wake: Option<picture::PictureWake>,
    pub(super) zoom: ViewerZoom,
    before_actual: Option<(ViewerZoom, Point<Pixels>)>,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    turns: u8,
    shown: std::cell::RefCell<Option<Key>>,
    scale: std::cell::Cell<f32>,
    grouped: std::cell::OnceCell<bool>,
}
fn fit_width(m: Metrics, b: Bounds<Pixels>) -> f32 {
    (f32::from(b.size.width) - 68.).max(24.) / m.width
}
fn fit(m: Metrics, b: Bounds<Pixels>) -> f32 {
    // 左右给纸边和阴影留气口；底部给浮动工具条留出空间，不遮住公式下标。
    fit_width(m, b).min((f32::from(b.size.height) - 152.).max(24.) / m.height)
}

/// 标签描述当前状态，轻点一次进入下一种。棋盘按昼夜选纹理，所以切主题时
/// 不需要篡改用户选择，也不必在循环中连续点两种棋盘才能到达纯色。
fn background(ground: PictureGround) -> (&'static str, PictureGround) {
    use PictureGround::*;
    match ground {
        Theme => (tr("主题底"), Transparent),
        Transparent | DarkTransparent => (tr("棋盘格"), White),
        White => (tr("浅底"), Black),
        Black => (tr("深底"), Theme),
        Paper(_) => (tr("纸面"), Theme),
    }
}

/// 图和底使用同一父元素。外图只在图片矩形内铺底，超大图只提交屏幕内的格子；
/// 公式和图表的留白在内容框之外，不参与缩放倍率和复制像素的计算。
fn mounted_picture(image: Div, ground: Option<PictureGround>, paper: Theme) -> (Div, f32, f32) {
    if let Some(ground) = ground {
        let ground = if ground == PictureGround::Transparent && paper.is_dark {
            PictureGround::DarkTransparent
        } else {
            ground
        };
        let backing = gpui::canvas(
            |_, _, _| (),
            move |b, _, w, cx| {
                let visible = b.intersect(&w.content_mask().bounds);
                if visible.size.width > px(0.) && visible.size.height > px(0.) {
                    w.with_content_mask(Some(gpui::ContentMask { bounds: visible }), |w| {
                        picture::paint_view_ground(ground, visible, w, paper, cx);
                    });
                }
            },
        )
        .absolute()
        .inset_0();
        return (div().child(backing).child(image), 0., 0.);
    }
    let (x, y) = (20., 16.);
    let card = div()
        .rounded(px(14.))
        .bg(paper.surface)
        .border_1()
        .border_color(paper.line)
        .shadow_md()
        .px(px(x - 1.))
        .py(px(y - 1.))
        .child(image);
    (card, x, y)
}
fn zoom_pan(old: Point<Pixels>, at: Point<Pixels>, ratio: f32) -> Point<Pixels> {
    at - (at - old) * ratio
}
/// 相对适配尺寸的倍率。平移用逻辑像素，不让缩放改变列表项高度。
#[derive(Clone, Copy)]
pub(super) struct Diagram {
    pub zoom: f32,
    pub pan: Point<Pixels>,
    transition: Option<(Instant, f32, Point<Pixels>)>,
}
impl Default for Diagram {
    fn default() -> Self {
        Self {
            zoom: 1.,
            pan: Point::default(),
            transition: None,
        }
    }
}
impl Diagram {
    fn sample(self) -> (f32, Point<Pixels>, bool) {
        let Some((time, from, pan)) = self.transition else {
            return (self.zoom, self.pan, false);
        };
        let t = (time.elapsed().as_secs_f32() / 0.105).min(1.);
        let k = anim::ease_out_cubic(t);
        (
            from + (self.zoom - from) * k,
            pan + (self.pan - pan) * k,
            t < 1.,
        )
    }
    pub fn reset(&mut self) {
        let (from, pan, _) = self.sample();
        *self = Self {
            transition: Some((Instant::now(), from, pan)),
            ..Default::default()
        };
    }
    pub fn scale(&mut self, ratio: f32, anchor: Point<Pixels>) {
        let next = (self.zoom * ratio).clamp(0.4, 4.);
        if next == self.zoom {
            return;
        }
        let (from, pan, _) = self.sample();
        self.transition = Some((Instant::now(), from, pan));
        self.pan = zoom_pan(self.pan, anchor, next / self.zoom);
        self.zoom = next;
    }
}
impl Viewer {
    fn set_zoom(&mut self, zoom: ViewerZoom) {
        self.before_actual = None;
        self.zoom = zoom;
    }

    fn press(
        &mut self,
        count: usize,
        at: Point<Pixels>,
        center: Point<Pixels>,
        back: DoubleClickReturn,
    ) {
        use ViewerZoom::*;
        let image = matches!(self.asset.key.source.content, Content::External(..));
        // 图片只消费完整点击对；三击的第三下可以开始平移，不再次反转倍率。
        if count < 2 || (image && count % 2 == 1) {
            self.drag = Some(at);
            return;
        }
        self.drag = None;
        if !image {
            // 公式与图表继续在适窗与原大之间切换，不读图片返回点。
            self.set_zoom(if self.zoom == Window { Actual } else { Window });
            self.pan = Point::default();
        } else if self.zoom == Actual {
            let saved = self.before_actual.take();
            (self.zoom, self.pan) = match back {
                DoubleClickReturn::FitWindow => (Window, Point::default()),
                DoubleClickReturn::FitWidth => (Width, Point::default()),
                DoubleClickReturn::Previous => saved.unwrap_or((Window, Point::default())),
            };
        } else {
            self.before_actual = Some((self.zoom, self.pan));
            self.pan = zoom_pan(self.pan, at - center, 1. / self.scale.get());
            self.zoom = Actual;
        }
    }

    pub fn new(asset: Asset) -> Self {
        Self {
            asset,
            ground: PictureGround::Theme,
            boundary: Default::default(),
            wake: None,
            zoom: ViewerZoom::Window,
            before_actual: None,
            pan: Point::default(),
            drag: None,
            turns: 0,
            shown: Default::default(),
            scale: std::cell::Cell::new(1.),
            grouped: Default::default(),
        }
    }
}
fn copy(value: Arc<str>, cx: &mut App) {
    state(cx).next_copy();
    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
}
fn picture(asset: &Asset, r: &Ready, width: f32, height: f32, viewer: bool) -> Div {
    // 每次交给 GPUI 的只有一帧；动画时钟由窗口统一管理。
    let id = (
        if viewer { "md-large" } else { "md-image" },
        asset.raw.start,
    );
    div().w(px(width)).h(px(height)).flex_none().child(
        gpui::img(r.image.clone())
            .id(id)
            .size_full()
            .when(
                !viewer && matches!(asset.key.source.content, Content::External(..)),
                |pic| pic.rounded(px((width.min(height) * 0.08).min(9.))),
            )
            .object_fit(gpui::ObjectFit::Fill),
    )
}
fn source(f: &TextFile, url: &str, t: Theme) -> Source {
    let reference = if let Some(root) = &f.book_media {
        if url.split_once('.').is_some_and(|(id, ext)| {
            id.len() == 16
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        }) {
            mm::Reference::Embedded(root.join(url))
        } else {
            mm::Reference::Anchor
        }
    } else {
        mm::resolve(f.path.as_deref(), url).0
    };
    Source::new(
        Content::External(reference, f.preview.media_epoch.clone()),
        t,
        1.,
    )
}
/// 默认只限制阅读高度，不放大小图；手调宽度优先于预览上限，但不会挤出当前单元格。
fn dimensions(
    img: &md::Image,
    m: Metrics,
    width: f32,
    cap: Option<f32>,
    manual: Option<f32>,
) -> (f32, f32) {
    let w = img
        .width
        .map(|w| w as f32)
        .unwrap_or_else(|| {
            img.height
                .map_or(m.width, |h| h as f32 * m.width / m.height)
        })
        .max(1.);
    let h = img
        .height
        .map_or(w * m.height / m.width, |h| h as f32)
        .max(1.);
    let scale = match manual {
        Some(n) => n.max(1.) / w,
        None => cap.map_or(1., |v| (v * 0.38 / h).min(1.)),
    }
    .min(width.max(1.) / w)
    .min(16384. / h);
    (w * scale, h * scale)
}
impl Painter<'_> {
    pub(super) fn fetch(&self, asset: &Asset) -> Option<Result<Ready, String>> {
        if !matches!(asset.key.source.content, Content::External(..)) {
            self.requests.borrow_mut().push(asset.key.clone());
        }
        mm::peek(self.cx, &asset.key)
    }
    pub(super) fn copy_button(&self, asset: &Asset, label: &'static str) -> gpui::Stateful<Div> {
        let value = asset.copy.clone();
        let (id, at) = (self.fmt.id, asset.raw.start);
        let copied = self.copied(at);
        let view = self.fmt.view.clone();
        let t = self.fmt.t;
        row()
            .id(("md-copy", asset.raw.start))
            .gap_1()
            .px_2()
            .h(px(26.))
            .cursor_pointer()
            .rounded_md()
            .bg(t.chrome)
            .text_color(t.muted)
            .text_size(ui_size(12.))
            .hover(move |d| d.bg(t.soft).text_color(t.accent))
            .role(gpui::Role::Button)
            .aria_label(if label.is_empty() {
                tr("复制源码")
            } else {
                label
            })
            .active(move |d| d.bg(t.line))
            .child(
                icon(if copied { "check" } else { "copy" }, 13.).text_color(if copied {
                    // 与代码块复制按钮保持相同的图标反馈。
                    readable(rgb(0x279969), t.chrome)
                } else {
                    t.muted
                }),
            )
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                copy(value.clone(), cx);
                let _ = view.update(cx, |v, cx| v.copied_code(id, at, cx));
            })
    }
    pub(super) fn retry_button(&self, asset: &Asset) -> gpui::Stateful<Div> {
        let key = asset.key.clone();
        let view = self.fmt.view.clone();
        row()
            .id(("retry-media", asset.raw.start))
            .px_2()
            .h(px(26.))
            .text_size(ui_size(12.))
            .cursor_pointer()
            .text_color(self.fmt.t.accent)
            .child(tr("重试"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                mm::retry(cx, &key);
                let _ = view.update(cx, |_, cx| cx.notify());
            })
    }
    pub(super) fn asset(
        &self,
        source: Source,
        raw: Range<usize>,
        value: &str,
        width: f32,
    ) -> Asset {
        Asset {
            key: source.request(width, self.w.scale_factor()),
            photo: None,
            raw,
            copy: Arc::from(value),
        }
    }
    pub(super) fn diagram(&self, asset: &Asset, r: &Ready, width: f32) -> Div {
        let at = asset.raw.start;
        let id = self.fmt.id;
        let m = r.metrics;
        let d = self.reading().local(at).diagram;
        let fit = (width / m.width).min(680. / m.height).min(1.35);
        let h = (m.height * fit + 28.).max(96.);
        let w = width + 26.;
        let (zoom, pan, moving) = if self.fmt.still {
            (d.zoom, d.pan, false)
        } else {
            d.sample()
        };
        let dw = m.width * fit * zoom;
        let dh = m.height * fit * zoom;
        // 缩放当帧直接复用纹理；仅跨越清晰度档位才向后台申请更高分辨率。
        let mut sharp = asset.clone();
        let tier = if d.zoom > 2. {
            4.
        } else if d.zoom > 1. {
            2.
        } else {
            1.
        };
        sharp.key = asset
            .key
            .source
            .request(width * tier, self.w.scale_factor());
        let crisp = (tier > 1.)
            .then(|| self.fetch(&sharp))
            .flatten()
            .and_then(Result::ok);
        let view = self.fmt.view.clone();
        let canvas = div()
            .w(px(w))
            .h(px(h))
            .overflow_hidden()
            .flex_none()
            .bg(self.fmt.t.surface)
            .when(moving, |d| {
                d.child(
                    gpui::canvas(|_, _, _| (), |_, _, w, _| w.request_animation_frame())
                        .absolute()
                        .inset_0(),
                )
            })
            .cursor(if self.fmt.panning == Some(at) {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .child(
                picture(asset, crisp.as_ref().unwrap_or(r), dw, dh, false)
                    .absolute()
                    .left(px((w - dw) * 0.5) + pan.x)
                    .top(px((h - dh) * 0.5) + pan.y),
            )
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                let _ = view.update(cx, |v, cx| {
                    if v.nav.reading() != Some(id) || v.modal != Modal::None {
                        return;
                    }
                    let Some(s) = tab_mut(cx, id).text_mut() else {
                        return;
                    };
                    s.reading.focused = Some(at);
                    let diagram = &mut s.reading.local.entry(at).or_default().diagram;
                    if e.click_count >= 2 {
                        diagram.reset();
                    } else {
                        diagram.zoom = zoom;
                        diagram.pan = pan;
                        diagram.transition = None;
                        v.drag_button = MouseButton::Left;
                        v.drag = Some(Drag::MarkdownMedia(Grab::Diagram {
                            tab: id,
                            at,
                            origin: e.position,
                            pan: diagram.pan,
                        }));
                    }
                    cx.notify();
                });
            });
        self.region(
            canvas,
            asset.raw.clone(),
            Some(Follow::Canvas(Point::default())),
            (0., 0.),
        )
    }
    pub(super) fn image_box(
        &self,
        img: &md::Image,
        raw: Range<usize>,
        width: f32,
        em: f32,
    ) -> Boxed {
        let file = self.file();
        let t = self.fmt.t;
        let at = raw.start;
        let local = self.reading().local(at);
        let align = local.align.or(img.align).unwrap_or(md::HtmlAlign::Center);
        let draft = self.reading().draft_width(at);
        let manual = draft.or(local.image_width);
        let view_height = f32::from(self.fmt.viewport.size.height);
        let cap =
            self.fmt
                .limit_images
                .then_some(if view_height > 0. { view_height } else { 720. });
        // 拖动期间只拉伸原纹理，松手才按新宽度请求采样，避免每个鼠标包都解码一次。
        let sample = local
            .image_width
            .or(img.width.map(|n| n as f32))
            .unwrap_or(width)
            .min(width);
        let mut asset = self.asset(
            if file.book_pages.contains(&at)
                && let Some(p) = t.reading
            {
                source(&file, &img.url, t).page_image(p.key)
            } else {
                source(&file, &img.url, t)
            },
            raw.clone(),
            file.buf.text().get(raw.clone()).unwrap_or(&img.url),
            sample,
        );
        if local.image_width.is_none()
            && let Some(limit) = cap
        {
            asset.key.limit_height(limit * 0.38 * self.w.scale_factor());
        }
        let result = self
            .fetch(&asset)
            .or_else(|| mm::previous(self.cx, &asset.key).map(Ok));
        let label = if img.alt.is_empty() {
            tr("图片")
        } else {
            &img.alt
        };
        let description = if img.title.is_empty() {
            label.to_string()
        } else {
            format!("{label} · {}", img.title)
        };
        let loaded = matches!(result, Some(Ok(_)));
        let (mut node, w, h) = match result {
            Some(Ok(r)) => {
                let (w, h) = dimensions(img, r.metrics, width, cap, manual);
                let mut d = picture(&asset, &r, w, h, false).group("md-img");
                if w.min(h) >= 32. {
                    let left = align == md::HtmlAlign::Right;
                    // 不在手柄上截走 mouse-down；与图面走同一条抬起/拖动判定路径。
                    let handle = div()
                        .id(("resize-illustration", at))
                        .absolute()
                        .bottom(px(2.))
                        .when(left, |d| {
                            d.left(px(2.))
                                .border_l_2()
                                .rounded_bl(px(4.))
                                .cursor(CursorStyle::ResizeUpRightDownLeft)
                        })
                        .when(!left, |d| {
                            d.right(px(2.))
                                .border_r_2()
                                .rounded_br(px(4.))
                                .cursor(CursorStyle::ResizeUpLeftDownRight)
                        })
                        .border_b_2()
                        .size(px(9.))
                        .border_color(t.accent)
                        .role(gpui::Role::Button)
                        .aria_label(tr("拖动调整图片大小"))
                        .when(draft.is_none(), |d| {
                            d.opacity(0.).group_hover("md-img", |d| d.opacity(1.))
                        });
                    d = d.child(handle);
                }
                if draft.is_some() {
                    d = d.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .bg(t.elevated)
                            .text_color(t.ink)
                            .text_size(ui_size(12.))
                            .child(format!("{w:.0} × {h:.0}  ·  {:.0}%", w / width * 100.)),
                    );
                }
                (d, w, h)
            }
            state => {
                let error = state.and_then(Result::err);
                let w = width.min(em * if error.is_some() { 25. } else { 14. });
                let h = (em * 2.7).max(40.);
                let mut d =
                    row()
                        .w(px(w))
                        .h(px(h))
                        .px_2()
                        .gap_1()
                        .rounded_md()
                        .bg(t.chrome)
                        .text_size(px(em * 0.8))
                        .text_color(t.muted)
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .child(div().truncate().child(label.to_string()))
                                .child(div().truncate().child(
                                    error.clone().unwrap_or_else(|| tr("正在排版…").into()),
                                )),
                        );
                if error.is_some() {
                    d = d.child(self.retry_button(&asset));
                }
                (d, w, h)
            }
        };
        asset.photo = Some(Photo {
            bounds: Default::default(),
            column: width,
            align,
            link: img.link.clone(),
            loaded,
            description: description.clone(),
        });
        node = self.region(
            node.cursor_pointer(),
            raw,
            Some(Follow::Enlarge(asset)),
            (0., 0.),
        );
        Boxed {
            node: div().child(
                node.id(("md-picture", at))
                    .role(gpui::Role::Image)
                    .aria_label(description),
            ),
            width: w,
            above: h,
            below: 0.,
        }
    }
    fn formula(&self, m: &md::Math, em: f32) -> Asset {
        self.asset(
            Source::new(
                Content::Formula(Arc::from(m.body.as_str()), m.display),
                self.fmt.t,
                em,
            ),
            m.raw.clone(),
            &m.body,
            0.,
        )
    }
    pub(super) fn math_box(&self, m: &md::Math, em: f32, width: f32) -> Option<Boxed> {
        let a = self.formula(m, em);
        match self.fetch(&a) {
            Some(Ok(r)) => {
                let Metrics {
                    width: w,
                    height: h,
                    depth,
                } = r.metrics;
                let scale = ((width - 4.).max(1.) / w).min(1.);
                let node = self.region(
                    picture(&a, &r, w * scale, h * scale, false).cursor_pointer(),
                    m.raw.clone(),
                    Some(Follow::Enlarge(a)),
                    (0., 0.),
                );
                Some(Boxed {
                    node: div().px(px(2.)).child(node),
                    width: w * scale + 4.,
                    above: (h - depth) * scale,
                    below: depth * scale,
                })
            }
            Some(Err(error)) => {
                let raw = self
                    .file()
                    .buf
                    .text()
                    .get(m.raw.clone())
                    .unwrap_or(&m.body)
                    .to_string();
                let label = format!("⚠ {raw}");
                let w = (em * label.chars().count() as f32).min(width);
                let h = em * 1.7 * (em * label.chars().count() as f32 / w.max(1.)).ceil();
                let t = self.fmt.t;
                let view = self.fmt.view.clone();
                let node = div().w(px(w)).child(
                    div()
                        .id(("bad-math", m.raw.start))
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(error.clone())
                        .text_size(px(em * 0.92))
                        .line_height(px(em * 1.55))
                        .rounded_md()
                        .bg(t.soft)
                        .text_color(t.ink)
                        .child(label)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |v, cx| v.notify(error.clone(), cx));
                        }),
                );
                Some(Boxed {
                    node,
                    width: w,
                    above: h,
                    below: 0.,
                })
            }
            // 后台排版的第一帧也不闪现带分隔符的 LaTeX。
            None => Some(Boxed {
                node: div().text_color(self.fmt.t.muted).child("…"),
                width: (em * 2.).min(width),
                above: em,
                below: em * 0.25,
            }),
        }
    }
    pub(super) fn display_math(&self, b: &Block, m: &md::Math, width: f32) -> Div {
        let a = self.formula(m, self.fmt.size * 1.14);
        let t = self.fmt.t;
        match self.fetch(&a) {
            Some(Ok(r)) => {
                let metrics = r.metrics;
                let picture = self.region(
                    picture(&a, &r, metrics.width, metrics.height, false).cursor_pointer(),
                    m.raw.clone(),
                    Some(Follow::Enlarge(a.clone())),
                    (0., 0.),
                );
                let child = row()
                    .justify_center()
                    .py(px((self.fmt.size * 1.45).max(30.)))
                    .child(picture);
                self.scroll_box(b, width, width.max(metrics.width), child)
                    .group("md-math")
                    .child(
                        row()
                            .absolute()
                            .right_0()
                            .top_0()
                            .gap_1()
                            .bg(t.elevated)
                            .rounded_md()
                            .opacity(0.)
                            .group_hover("md-math", |d| d.opacity(0.96))
                            .child(self.copy_button(&a, tr("复制 LaTeX 源码")))
                            .child(self.button("math-open", m.raw.start, tr("放大"), move |s| {
                                s.reading.viewer = Some(Viewer::new(a.clone()))
                            })),
                    )
            }
            Some(Err(reason)) => col()
                .p_2()
                .bg(t.chrome)
                .rounded_md()
                .child(
                    row().child(self.retry_button(&a)).child(
                        div()
                            .text_color(t.muted)
                            .text_size(ui_size(12.))
                            .child(reason),
                    ),
                )
                .child(self.raw(b.source_range.clone(), width - 16.)),
            None => row()
                .justify_center()
                .py_4()
                .text_color(t.muted)
                .child(tr("正在排版…")),
        }
    }
}

/// 只在用户切图时遍历语义树，不扫描目录，不触碰未引用的文件。
fn images<'a>(blocks: &'a [Block], out: &mut Vec<(Range<usize>, &'a str)>) {
    fn spans<'a>(group: &'a [Inline], out: &mut Vec<(Range<usize>, &'a str)>) {
        for s in group {
            if let Some(i) = &s.style.image {
                out.push((s.source_range.clone(), &i.url))
            }
        }
    }
    for b in blocks {
        match &b.kind {
            BlockKind::Image { url, .. } => out.push((b.source_range.clone(), url)),
            BlockKind::Paragraph(v) | BlockKind::Heading { content: v, .. } => spans(v, out),
            BlockKind::Table { rows, .. } => {
                for cell in rows.iter().flatten() {
                    spans(&cell.content, out)
                }
            }
            BlockKind::Details {
                summary, blocks, ..
            } => {
                spans(summary, out);
                images(blocks, out);
            }
            BlockKind::BlockQuote { blocks, .. }
            | BlockKind::HtmlGroup { blocks }
            | BlockKind::Footnote { blocks, .. } => images(blocks, out),
            BlockKind::List { items, .. } => {
                for i in items {
                    images(&i.blocks, out)
                }
            }
            _ => {}
        }
    }
}
pub(crate) fn set_viewer_ground(id: TabId, ground: PictureGround, cx: &mut App) {
    if let Some(v) = viewer(cx, id)
        && matches!(v.asset.key.source.content, Content::External(..))
    {
        v.ground = ground;
    }
}
fn viewer(cx: &mut App, id: TabId) -> Option<&mut Viewer> {
    tab_mut(cx, id).text_mut()?.reading.viewer.as_mut()
}
fn next_image(
    i: usize,
    step: isize,
    total: usize,
    enabled: bool,
) -> (usize, picture::BoundaryHint) {
    let target = (i as isize + step).rem_euclid(total as isize) as usize;
    (
        target,
        picture::BoundaryHint::request(enabled, i, target, 1, total),
    )
}

pub(crate) fn change(cx: &mut Context<WorkspaceWindow>, id: TabId, step: isize) {
    let enabled = prefs(cx).pictures.show_boundary_hint;
    let t = theme(cx);
    let Some(s) = tab_mut(cx, id).text_mut() else {
        return;
    };
    let Some(v) = &s.reading.viewer else { return };
    let f = s.file.borrow();
    let Some(doc) = &f.preview.md else { return };
    let mut refs = vec![];
    images(&doc.blocks, &mut refs);
    let Some(i) = refs.iter().position(|(r, _)| r.start == v.asset.raw.start) else {
        return;
    };
    let (target, boundary) = next_image(i, step, refs.len(), enabled);
    let (raw, url) = &refs[target];
    // 连续查看一组透明图时沿用本次选择，关闭再打开才恢复主题底。
    let mut next = Viewer::new(Asset {
        key: source(&f, url, t).request(0., 1.),
        raw: raw.clone(),
        photo: None,
        copy: Arc::from(f.buf.text().get(raw.clone()).unwrap_or(url)),
    });
    next.ground = v.ground;
    next.boundary = boundary;
    s.reading.viewer = Some(next);
}
#[derive(Debug, PartialEq)]
enum ViewerKey {
    Close,
    Prev,
    Next,
    Copy,
    Rotate,
    Zoom(f32),
    Fit,
    Native,
    Consume,
}
fn viewer_key(key: &str, ctrl: bool) -> ViewerKey {
    use ViewerKey::*;
    match (key, ctrl) {
        ("escape", _) => Close,
        ("left", false) => Prev,
        ("right", false) => Next,
        ("c", true) => Copy,
        ("r", false) => Rotate,
        ("+" | "=", _) => Zoom(1.2),
        ("-", _) => Zoom(1. / 1.2),
        ("0", _) => Fit,
        ("1", _) => Native,
        _ => Consume,
    }
}
impl WorkspaceWindow {
    /// 查看器是键盘模态层。哪怕不认识这个组合键，也不能回落到正文命令分发器。
    pub fn markdown_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return false;
        };
        if let Some(v) = &mut s.reading.viewer {
            use ViewerKey::*;
            match viewer_key(key, ctrl) {
                Close => {
                    s.reading.viewer = None;
                    w.focus(&self.focus, cx);
                }
                Prev => change(cx, id, -1),
                Next => change(cx, id, 1),
                Copy => {
                    let key = v.shown.borrow().clone();
                    if let Some(Ok(r)) = key.as_ref().and_then(|k| mm::peek(cx, k)) {
                        self.copy_markdown_pixels(r.image, w, cx);
                    }
                }
                Rotate => {
                    v.turns = (v.turns + 1) % 4;
                    v.before_actual = None;
                    v.pan = Point::default();
                }
                Zoom(k) => {
                    v.set_zoom(ViewerZoom::Free((v.scale.get() * k).clamp(0.002, 32.)));
                    v.pan = v.pan * k;
                }
                Fit | Native => {
                    v.set_zoom(if key == "1" {
                        ViewerZoom::Actual
                    } else {
                        ViewerZoom::Window
                    });
                    v.pan = Point::default();
                }
                Consume => return true,
            }
        } else if key != "escape"
            || (s.reading.menu.take().is_none() && s.reading.tools.take().is_none())
        {
            return false;
        }
        cx.notify();
        true
    }

    /// 右键显式调出，或文字选择恰好覆盖这个图片时显示。工具条不占正文排版高度。
    pub(super) fn image_tools(&self, id: TabId, cx: &Context<Self>) -> Option<Div> {
        let s = tab(cx, id).text()?;
        if s.reading.viewing() || self.drag.is_some() {
            return None;
        }
        let asset = s.reading.tools.clone().or_else(|| {
            let range = s.flow.range();
            if range.is_empty() {
                return None;
            }
            s.reading
                .regions
                .borrow()
                .iter()
                .find_map(|r| match &r.action {
                    Some(Follow::Enlarge(a)) if a.photo.is_some() && r.raw == range => {
                        Some(a.clone())
                    }
                    _ => None,
                })
        })?;
        let photo = asset.photo.clone()?;
        let at = asset.raw.start;
        let t = theme(cx);
        let b = s.flow.list.viewport_bounds();
        let width = f32::from(b.size.width).min(514.);
        let x = (f32::from(photo.bounds.center().x - b.left()) - width * 0.5)
            .clamp(0., (f32::from(b.size.width) - width).max(0.));
        let y = (f32::from(photo.bounds.top() - b.top()) - 66.)
            .clamp(0., (f32::from(b.size.height) - 106.).max(0.));
        let mut buttons = row().flex_wrap().gap_1();
        for (i, label) in [
            tr("放大"),
            tr("左对齐"),
            tr("居中"),
            tr("右对齐"),
            "25%",
            "50%",
            "75%",
            "100%",
            tr("重置"),
            tr("复制图片引用"),
            tr("打开链接"),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 10 && photo.link.is_none() {
                continue;
            }
            let a = asset.clone();
            let link = photo.link.clone();
            let column = photo.column;
            buttons = buttons.child(
                row()
                    .id(("photo-action", i))
                    .cursor_pointer()
                    .h(px(26.))
                    .px_1()
                    .rounded_md()
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .hover(move |d| d.bg(t.soft).text_color(t.accent))
                    .active(move |d| d.bg(t.line))
                    .when(i == 10, |d| d.child("🔗 "))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let Some(s) = tab_mut(cx, id).text_mut() else {
                            return;
                        };
                        s.reading.tools = None;
                        let pref = s.reading.local.entry(at).or_default();
                        match i {
                            0 => s.reading.viewer = Some(Viewer::new(a.clone())),
                            1..=3 => {
                                pref.align = Some(
                                    [
                                        md::HtmlAlign::Left,
                                        md::HtmlAlign::Center,
                                        md::HtmlAlign::Right,
                                    ][i - 1],
                                )
                            }
                            4..=7 => pref.image_width = Some(column * (i - 3) as f32 / 4.),
                            8 => {
                                pref.image_width = None;
                                pref.align = None;
                            }
                            9 => copy(a.copy.clone(), cx),
                            _ => {
                                if let Some(url) = &link {
                                    this.open_reference(id, url, w, cx)
                                }
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        Some(
            col()
                .absolute()
                .top(px(y))
                .left(px(x))
                .w(px(width))
                .p_1()
                .occlude()
                .rounded_lg()
                .shadow_md()
                .bg(t.elevated)
                .text_color(t.ink)
                .text_size(ui_size(12.))
                .child(
                    div()
                        .truncate()
                        .px_1()
                        .text_color(t.muted)
                        .child(photo.description),
                )
                .child(buttons),
        )
    }

    pub(super) fn media_layer(&self, id: TabId, w: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let s = tab(cx, id).text()?;
        let v = s.reading.viewer.as_ref()?;
        let b = s.flow.list.viewport_bounds();
        let asset = v.asset.clone();
        let external = matches!(asset.key.source.content, Content::External(..));
        // 动图或拖动会反复重绘。每次灯箱会话只扫描一次，公式和单张图片不画切图箭头。
        let grouped = self.app_fullscreen()
            && external
            && *v.grouped.get_or_init(|| {
                let f = s.file.borrow();
                let Some(doc) = &f.preview.md else {
                    return false;
                };
                let mut refs = vec![];
                images(&doc.blocks, &mut refs);
                refs.len() > 1 && refs.iter().any(|(r, _)| r.start == asset.raw.start)
            });
        // 同一帧的纸色同时用于卡片和后台排版；换肤未完成时宁可显示进度，
        // 也不沿用上一张深色/浅色位图。外部图片的内容键不受背景按钮影响。
        let paper = if external {
            t
        } else {
            let reading = reading_theme(cx);
            if reading.reading.is_some() {
                reading
            } else {
                t.media_paper()
            }
        };
        let source = asset.key.source.on_paper(paper);
        let ground = v.ground;
        let turns = v.turns;
        let zoom = v.zoom;
        let pan = v.pan;
        let dpi = w.scale_factor();
        let mut base = asset.key.clone();
        base.source = source.clone();
        let mut key = base.clone();
        let mut result = mm::peek(cx, &base);
        let mut scale = 1.;
        let mut marks = vec![base.clone()];
        if let Some(Ok(preview)) = &result {
            let m = preview.metrics;
            scale = zoom.scale(m, b, turns, dpi, external);
            let target_width = if scale == 1. && external || scale >= 1. && !preview.scalable {
                0.
            } else {
                m.width * scale
            };
            let mut target = source.request(target_width, 1.);
            target.turns = turns;
            // 已有的正文位图足够清晰时，在查看器中沿用同一条流，避免播放从头开始。
            let sampled = preview.image.size(0).width.0 as f32;
            let enough = !preview.scalable && sampled >= m.width * scale.min(1.) && turns == 0;
            if target != base && !enough {
                marks.push(target.clone());
                match mm::peek(cx, &target) {
                    None if turns == 0 => {}
                    other => {
                        result = other;
                        key = target;
                    }
                }
            }
        }
        v.scale.set(scale);
        v.shown.replace(Some(key.clone()));
        let owner = cx.entity_id();
        for k in marks {
            mm::mark(cx, owner, k.clone(), k == key);
        }
        let control_ink = readable(t.ink, t.elevated);
        let mut btns = row()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(t.elevated)
            .border_1()
            .border_color(t.line)
            .text_color(control_ink)
            .shadow_md()
            .max_w_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let mut layer = div()
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            // 高不透明度保留一点文档轮廓；深色使用当前画布的冷暖色而非固定蓝黑。
            .bg(gpui::Rgba {
                a: if t.is_dark { 0.92 } else { 0.94 },
                ..t.canvas
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, w, cx| {
                    this.markdown_key("escape", false, w, cx);
                    cx.stop_propagation();
                }),
            );
        // 排版中和失败时不为尚不可用的滑杆预留空白，让其余操作保持居中。
        let mut boundary = None;
        match result {
            Some(Ok(r)) => {
                // 只在拿到能随本帧显示的图片后计时，等待排版和加载失败不会消耗提示。
                if external {
                    let enabled = prefs(cx).pictures.show_boundary_hint;
                    let reduced = prefs(cx).reduce_motion || cx.reduce_motion();
                    let v = viewer(cx, id)?;
                    let now = Instant::now();
                    if enabled {
                        v.boundary.commit(now);
                    } else {
                        v.boundary = Default::default();
                    }
                    let (pill, deadline) = v.boundary.display(now, reduced, w);
                    if v.wake.as_ref().map(|a| a.0) != deadline {
                        let wake = deadline.map(|at| picture::wake_task(at, cx));
                        viewer(cx, id)?.wake = wake;
                    }
                    boundary = pill;
                }
                let m = r.metrics;
                let (sw, sh) = if turns % 2 == 0 {
                    (m.width, m.height)
                } else {
                    (m.height, m.width)
                };
                let (width, height) = (sw * scale / dpi, sh * scale / dpi);
                let center = b.center() + pan;
                let snap = |p: Pixels| px((f32::from(p) * dpi).round() / dpi);
                let (mounted, pad_x, pad_y) = mounted_picture(
                    picture(&asset, &r, width, height, true),
                    external.then_some(ground),
                    paper,
                );
                layer = layer
                    .child(
                        mounted
                            .absolute()
                            .w(px(width + 2. * pad_x))
                            .h(px(height + 2. * pad_y))
                            .left(snap(center.x - px(width / 2.)) - b.left() - px(pad_x))
                            .top(snap(center.y - px(height / 2.)) - b.top() - px(pad_y))
                            .cursor(CursorStyle::OpenHand)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_, e: &gpui::MouseDownEvent, _, cx| {
                                    let back = prefs(cx).pictures.double_click_return;
                                    if let Some(v) = viewer(cx, id) {
                                        v.press(e.click_count, e.position, b.center(), back);
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                    .on_scroll(cx.listener(move |_, e: &gpui::ScrollEvent, _, cx| {
                        if let Some(v) = viewer(cx, id) {
                            let step = f32::from(e.delta.pixel_delta(px(28.)).y) * 0.006;
                            let next = (scale * step.clamp(-0.7, 0.7).exp()).clamp(0.002, 32.);
                            v.pan = zoom_pan(v.pan, e.position - b.center(), next / scale);
                            v.set_zoom(ViewerZoom::Free(next));
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .on_mouse_move(cx.listener(move |_, e: &gpui::MouseMoveEvent, _, cx| {
                        if let Some(v) = viewer(cx, id) {
                            if e.pressed_button != Some(MouseButton::Left) {
                                v.drag = None
                            } else if let Some(p) = v.drag {
                                v.drag = Some(e.position);
                                v.pan = v.pan + e.position - p;
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            if let Some(v) = viewer(cx, id) {
                                v.drag = None
                            }
                        }),
                    );
                btns = btns
                    .child(
                        slider(id, scale, t, cx).map(smoke_ui!(app(cx).isolated(), |d| {
                            d.child(self.probe_exact(crate::smoke::MD_ZOOM))
                        })),
                    )
                    .child(
                        div()
                            .text_size(ui_size(12.))
                            .text_color(readable(t.muted, t.elevated))
                            .child(format!("{:.0}%", scale * 100.)),
                    );
            }
            Some(Err(msg)) => {
                layer = layer.flex().items_center().justify_center().child(
                    col()
                        .p_3()
                        .max_w_full()
                        .rounded_lg()
                        .bg(t.elevated)
                        .text_color(control_ink)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(msg)
                        .child(
                            div()
                                .id("viewer-retry")
                                .cursor_pointer()
                                .text_color(readable(t.accent, t.elevated))
                                .child(tr("重试"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    mm::retry(cx, &key);
                                    cx.notify();
                                })),
                        ),
                );
            }
            None => {
                layer = layer
                    .flex()
                    .items_center()
                    .justify_center()
                    // 独立的不透明纸面避免正文图案从提示文字后透出。
                    .child(
                        panel(t)
                            .rounded_full()
                            .px_4()
                            .py_2()
                            .text_color(control_ink)
                            .child(tr("正在排版…")),
                    )
            }
        }
        if external {
            let (label, next) = background(ground);
            btns = btns
                .child(
                    row()
                        .id("viewer-background")
                        .role(gpui::Role::Button)
                        .aria_label(format!("{} · {label}", tr("切换图片背景")))
                        .tooltip(|_, cx| cx.new(|_| Tip::action(tr("切换图片背景"))).into())
                        .h(px(30.))
                        .flex_none()
                        .gap_1()
                        .px_2()
                        .rounded_md()
                        .cursor_pointer()
                        .text_size(ui_size(12.))
                        .hover(move |d| d.bg(t.soft))
                        .active(move |d| d.bg(t.line))
                        .child(icon("ground", 15.).text_color(control_ink))
                        .child(label)
                        .map(|button| {
                            // 只给真窗测试留下按钮中心，不能靠直接赋值代替实际点击。
                            #[cfg(all(test, windows))]
                            let button = button.relative().child(tests::probe(false));
                            button
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(v) = viewer(cx, id) {
                                v.ground = next;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    tool(
                        "▾",
                        matches!(ground, PictureGround::Paper(_)),
                        cx,
                        move |v, w, cx| v.local_ground_menu(true, ground, w, cx),
                    )
                    .map(|button| {
                        #[cfg(all(test, windows))]
                        let button = button.relative().child(tests::probe(true));
                        button
                    })
                    .aria_label(tr("纸面颜色预设"))
                    .tooltip(|_, cx| cx.new(|_| Tip::text(tr("纸面颜色预设").to_owned())).into()),
                );
        }
        for (i, (label, key)) in [
            ("‹", "left"),
            ("›", "right"),
            (tr("适应窗口"), "0"),
            ("1:1", "1"),
            ("↻", "r"),
            (tr("复制图片"), "c"),
            (
                if external {
                    tr("复制图片引用")
                } else {
                    tr("复制源码")
                },
                "ref",
            ),
            ("×", "escape"),
        ]
        .into_iter()
        .enumerate()
        {
            if i < 2 && !external {
                continue;
            }
            let value = asset.copy.clone();
            btns = btns.child(
                row()
                    .id(("viewer-action", i))
                    .cursor_pointer()
                    .rounded_md()
                    .h(px(30.))
                    .px_2()
                    .role(gpui::Role::Button)
                    .aria_label(match key {
                        "r" => tr("旋转"),
                        "escape" => tr("关闭"),
                        _ => label,
                    })
                    .text_size(ui_size(if matches!(i, 0 | 1 | 4 | 7) { 18. } else { 12. }))
                    .text_color(control_ink)
                    .hover(move |d| d.bg(t.soft))
                    .active(move |d| d.bg(t.line))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if key == "ref" {
                            copy(value.clone(), cx)
                        } else {
                            this.markdown_key(key, key == "c", w, cx);
                        }
                    })),
            );
        }
        if grouped && b.size.width > px(180.) && b.size.height > px(195.) {
            for left in [true, false] {
                if self.edge_clear(id, b.size.height.into(), left, cx) {
                    layer = layer.child(self.lightbox_edge(id, left, cx));
                }
            }
        }
        Some(
            layer.children(boundary).child(
                row()
                    .absolute()
                    .bottom_4()
                    .w_full()
                    .justify_center()
                    .child(btns.flex_wrap()),
            ),
        )
    }
}
#[test]
fn transparent_background_cycles_without_redecoding() {
    use PictureGround::*;
    let source = Source::new(
        Content::External(mm::Reference::Anchor, Default::default()),
        themes()[0].face(false),
        1.,
    );
    let mut ground = Theme;
    // 亮暗切换和四种底色都不改变媒体键，避免 GIF 重播、SVG 再下载。
    for expected in [Transparent, White, Black, Theme] {
        ground = background(ground).1;
        assert_eq!(ground, expected);
        assert_eq!(source, source.on_paper(themes()[3].face(true)));
    }
}
#[test]
fn viewer_consumes_document_shortcuts() {
    for key in ["a", "v", "x", "z", "s", "y", "backspace", "delete"] {
        assert_eq!(viewer_key(key, true), ViewerKey::Consume);
    }
    assert_eq!(viewer_key("c", true), ViewerKey::Copy);
}
#[test]
fn viewer_boundary_waits_for_ready_images_and_wraps() {
    use picture::BoundaryHint;
    let (index, mut last) = next_image(0, -1, 3, true);
    assert_eq!(index, 2);
    assert_eq!(last, BoundaryHint::request(true, 0, 2, 1, 3));
    let (index, first) = next_image(index, 1, 3, true);
    assert_eq!(index, 0);
    assert_ne!(first, last);
    assert!(last.commit(Instant::now()));
    assert!(!last.commit(Instant::now()));
    assert_eq!(next_image(0, 1, 3, true).1, BoundaryHint::Off);
    assert_eq!(next_image(0, 1, 1, true).1, BoundaryHint::Off);
    assert_eq!(next_image(2, 1, 3, false).1, BoundaryHint::Off);
}

#[test]
fn image_viewer_inspection_and_rotation() {
    use ViewerZoom::*;
    let mut v = test_viewer(Content::External(mm::Reference::Anchor, Default::default()));
    let at = point(px(60.), px(30.));
    let center = point(px(50.), px(50.));
    let saved = point(px(4.), px(-8.));
    v.pan = saved;
    v.scale.set(0.5);
    v.set_zoom(Free(0.5));
    for count in 1..=3 {
        v.press(count, at, center, DoubleClickReturn::Previous);
    }
    assert_eq!(v.zoom, Actual);
    assert_eq!(v.pan, zoom_pan(saved, at - center, 2.));
    v.press(4, at, center, DoubleClickReturn::Previous);
    assert_eq!((v.zoom, v.pan), (Free(0.5), saved));
    v.set_zoom(Free(1.));
    v.press(2, at, center, DoubleClickReturn::FitWidth);
    assert_eq!(v.zoom, Actual);
    v.press(2, at, center, DoubleClickReturn::FitWidth);
    assert_eq!(v.zoom, Width);
    let m = Metrics {
        width: 1000.,
        height: 400.,
        depth: 0.,
    };
    let b = Bounds::new(Point::default(), size(px(568.), px(400.)));
    assert_eq!(v.zoom.scale(m, b, 0, 2., true), 1.);
    assert_eq!(v.zoom.scale(m, b, 1, 2., true), 2.5);
    v.set_zoom(Actual);
    v.press(2, at, center, DoubleClickReturn::Previous);
    assert_eq!(v.zoom, Window);
    v.set_zoom(Free(2.));
    v.press(2, at, center, Default::default());
    v.press(2, at, center, Default::default());
    assert_eq!(v.zoom, Window);
}

#[cfg(test)]
fn test_viewer(content: Content) -> Viewer {
    Viewer::new(Asset {
        key: Source::new(content, crate::theme::themes()[0].face(false), 16.).request(0., 1.),
        raw: 0..1,
        photo: None,
        copy: "".into(),
    })
}

#[test]
fn formula_and_diagram_ignore_picture_return() {
    for source in [
        Content::Formula("x".into(), true),
        Content::Diagram("x".into()),
    ] {
        let mut v = test_viewer(source);
        v.set_zoom(ViewerZoom::Free(3.));
        v.press(
            2,
            Point::default(),
            Point::default(),
            DoubleClickReturn::FitWidth,
        );
        assert_eq!(v.zoom, ViewerZoom::Window);
        assert!(v.before_actual.is_none());
    }
}

#[test]
fn zoom_keeps_pointer() {
    let at = point(px(96.), px(-84.));
    let pan = point(px(-12.), px(5.));
    assert_eq!(at - zoom_pan(pan, at, 2.), (at - pan) * 2.);
}

#[test]
fn reading_limit_and_manual_resize() {
    let img = md::Image {
        width: None,
        height: None,
        alt: String::new(),
        title: String::new(),
        link: None,
        url: String::new(),
        align: None,
    };
    let m = Metrics {
        width: 1600.,
        height: 1200.,
        depth: 0.,
    };
    let (w, h) = dimensions(&img, m, 960., Some(750.), None);
    assert!((w - 380.).abs() < 0.01 && (h - 285.).abs() < 0.01);
    assert_eq!(
        dimensions(&img, m, 960., Some(750.), Some(800.)),
        (800., 600.)
    );
    // 960/1600 在 f32 中不是精确小数；与预览尺寸采用相同的亚像素容差。
    let (w, h) = dimensions(&img, m, 960., None, None);
    assert!((w - 960.).abs() < 0.01 && (h - 720.).abs() < 0.01);
}
