//! 行内、表格和查看器共用内容键。查看器只改变屏幕坐标，不触动列表、焦点或缓冲。
use super::*;
use inline::Boxed;
use mm::{Content, Key, Metrics, Ready, Source};

/// 复用窗口指针捕获，拖出控件仍能移动和松手。只改分栏视图，不写回文档。
#[derive(Clone, Copy)]
pub enum Grab {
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
    Size {
        tab: TabId,
        at: usize,
        origin: Point<Pixels>,
        w: f32,
        h: f32,
        max: f32,
    },
    Slider {
        tab: TabId,
        track: Bounds<Pixels>,
    },
}
impl Grab {
    pub fn apply(self, p: Point<Pixels>, cx: &mut Context<WorkspaceWindow>) {
        match self {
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
            Self::Size {
                tab: id,
                at,
                origin,
                w,
                h,
                max,
            } => {
                if let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut) {
                    let d = p - origin;
                    // 位移投影到对角线，横拖、竖拖和任意比例图片都可操作。
                    let delta = (f32::from(d.x) * w + f32::from(d.y) * h) / (w * w + h * h);
                    let min = 32f32.max(26. * w / h).min(max);
                    let new_width = (w * (1. + delta)).clamp(min, max);
                    s.reading.local.entry(at).or_default().image_width = Some(new_width);
                }
            }
            Self::Slider { tab: id, track } => {
                if let Some(v) = viewer(cx, id) {
                    let fraction = ((p.x - track.left()) / track.size.width).clamp(0., 1.);
                    v.zoom = Some(2f32.powf(fraction * 8. - 4.));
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
pub(super) struct Asset {
    pub key: Key,
    pub raw: Range<usize>,
    pub copy: Arc<str>,
}
pub(super) struct Viewer {
    asset: Asset,
    pub(super) zoom: Option<f32>,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
}
fn fit(m: Metrics, b: Bounds<Pixels>) -> f32 {
    ((f32::from(b.size.width) - 44.).max(24.) / m.width)
        .min((f32::from(b.size.height) - 124.).max(24.) / m.height)
        .min(1.)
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
    pub fn new(asset: Asset) -> Self {
        Self {
            asset,
            zoom: None,
            pan: Point::default(),
            drag: None,
        }
    }
}
fn copy(value: Arc<str>, cx: &mut App) {
    state(cx).next_copy();
    cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
}
fn picture(asset: &Asset, r: &Ready, width: f32, height: f32, viewer: bool) -> Div {
    // GPUI 的动画帧保存在 ElementId 下。同图多处引用、正文和浮层必须各自计时。
    let id = (
        if viewer { "md-large" } else { "md-image" },
        asset.raw.start,
    );
    div().w(px(width)).h(px(height)).flex_none().child(
        gpui::img(r.image.clone())
            .id(id)
            .size_full()
            .when(
                !viewer && matches!(asset.key.source.content, Content::Local(..)),
                |pic| pic.rounded(px((width.min(height) * 0.08).min(9.))),
            )
            .object_fit(gpui::ObjectFit::Fill),
    )
}
fn local(f: &TextFile, url: &str, t: Theme, still: bool) -> Option<Source> {
    let path = mm::relative(f.path.as_deref()?, url)?;
    Some(Source::new(
        Content::Local(path, f.preview.media_epoch, still),
        t,
        1.,
    ))
}
fn is_bitmap(src: &Source) -> bool {
    matches!(&src.content,Content::Local(p,..) if !p.extension().is_some_and(|v|v.eq_ignore_ascii_case("svg")))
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
        let value = mm::peek(self.cx, &asset.key);
        if value.is_none() {
            let mut keys = self.requests.borrow_mut();
            if keys.len() < 32 && !keys.contains(&asset.key) {
                keys.push(asset.key.clone());
            }
        }
        value
    }
    pub(super) fn copy_button(&self, asset: &Asset, label: &'static str) -> gpui::Stateful<Div> {
        let value = asset.copy.clone();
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
            .child(icon("copy", 13.))
            .child(label)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                copy(value.clone(), cx);
                let _ = view.update(cx, |v, cx| v.notify(tr("已复制源码"), cx));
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
        let key = if is_bitmap(&source) {
            source.request(0., 1.)
        } else {
            source.request(width, self.w.scale_factor())
        };
        Asset {
            key,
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
        let label = if img.alt.is_empty() {
            tr("插图暂不可用")
        } else {
            &img.alt
        };
        let source = local(&file, &img.url, t, self.fmt.still);
        let mut asset = None;
        let result = if let Some(src) = source {
            let a = self.asset(
                src,
                raw.clone(),
                file.buf.text().get(raw.clone()).unwrap_or(&img.url),
                img.width.map_or(width, |w| width.min(w as f32)),
            );
            let r = self.fetch(&a);
            asset = Some(a);
            r
        } else {
            Some(Err(tr("仅允许文档目录中的本地文件").into()))
        };
        if let (Some(Ok(r)), Some(a)) = (&result, &asset) {
            let at = raw.start;
            let view_height = f32::from(self.fmt.viewport.size.height);
            let cap =
                self.fmt
                    .limit_images
                    .then_some(if view_height > 0. { view_height } else { 720. });
            let (w, h) = dimensions(
                img,
                r.metrics,
                width,
                cap,
                self.reading().local(at).image_width,
            );
            let tip = if img.title.is_empty() {
                img.alt.clone()
            } else {
                img.title.clone()
            };
            let action = img
                .link
                .clone()
                .map(Follow::Link)
                .unwrap_or_else(|| Follow::Enlarge(a.clone()));
            let enlarged = a.clone();
            let mut d = picture(a, r, w, h, false).group("md-img").cursor_pointer();
            if w >= 32. && h >= 32.
                || self.fmt.sizing == Some(at)
                || self.reading().local(at).image_width.is_some()
            {
                let view = self.fmt.view.clone();
                let id = self.fmt.id;
                let sizing = self.fmt.sizing == Some(at);
                let handle = row()
                    .id(("resize-illustration", at))
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .size(px((w.min(h) * 0.28).clamp(12., 22.)))
                    .text_size(px((w.min(h) * 0.2).clamp(9., 15.)))
                    .justify_center()
                    .rounded_tl(px(7.))
                    .bg(t.elevated)
                    .text_color(t.accent)
                    .cursor(CursorStyle::ResizeUpLeftDownRight)
                    .child("◢")
                    .when(!sizing, |d| {
                        d.opacity(0.).group_hover("md-img", |d| d.opacity(0.9))
                    })
                    .tooltip(|_, cx| {
                        cx.new(|_| Tip::text(tr("拖动调整图片大小，双击还原").into()))
                            .into()
                    })
                    .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                        cx.stop_propagation();
                        let _ = view.update(cx, |v, cx| {
                            if v.nav.reading() != Some(id) || v.modal != Modal::None {
                                return;
                            }
                            let Some(s) = tab_mut(cx, id).text_mut() else {
                                return;
                            };
                            if s.flow.marked.is_some() {
                                return;
                            }
                            if e.click_count >= 2 {
                                s.reading.local.entry(at).or_default().image_width = None;
                            } else {
                                v.drag_button = MouseButton::Left;
                                v.drag = Some(Drag::MarkdownMedia(Grab::Size {
                                    tab: id,
                                    at,
                                    origin: e.position,
                                    w,
                                    h,
                                    max: width,
                                }));
                            }
                            cx.notify();
                        });
                    });
                d = d.child(handle).when(sizing, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .bg(t.elevated)
                            .text_color(t.ink)
                            .text_size(ui_size(11.))
                            .px_1()
                            .rounded_tr_md()
                            .child(format!("{w:.0} × {h:.0}")),
                    )
                });
            }
            if img.link.is_some() {
                d = d.child(
                    self.button("image-expand", raw.start, "⤢", move |s| {
                        s.reading.viewer = Some(Viewer::new(enlarged.clone()))
                    })
                    .absolute()
                    .top_0()
                    .right_0()
                    .bg(t.elevated)
                    .opacity(0.)
                    .group_hover("md-img", |d| d.opacity(1.)),
                );
            }
            let d = self
                .region(d, raw.clone(), Some(action), (0., 0.))
                .id(("md-img-tip", raw.start))
                .when(!tip.is_empty(), |d| {
                    d.tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
                });
            return Boxed {
                node: div().child(d),
                width: w,
                above: h,
                below: 0.,
            };
        }
        let error = result.and_then(Result::err);
        let w = (em * (label.chars().count().min(24) + 5) as f32).min(width);
        let h = (em * 1.65).max(26.);
        let mut d = row()
            .w(px(w))
            .h(px(h))
            .px_1()
            .gap_1()
            .bg(t.chrome)
            .rounded_md()
            .text_size(px(em * 0.8))
            .text_color(t.muted)
            .child(div().truncate().child(label.to_string()));
        if let (Some(a), Some(_)) = (asset.as_ref(), error.as_ref()) {
            d = d.child(self.retry_button(a));
        }
        let tip = error.unwrap_or_else(|| tr("正在排版…").into());
        let node = div().child(
            d.id(("image-error", raw.start))
                .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into()),
        );
        Boxed {
            node,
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
                let node = div().w(px(w)).child(
                    div()
                        .id(("bad-math", m.raw.start))
                        .text_size(px(em * 0.92))
                        .line_height(px(em * 1.55))
                        .rounded_md()
                        .bg(t.soft)
                        .text_color(t.ink)
                        .child(label)
                        .tooltip(move |_, cx| cx.new(|_| Tip::text(error.clone())).into()),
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
                            .child(self.copy_button(&a, "复制 LaTeX"))
                            .child(self.button("math-open", m.raw.start, "放大", move |s| {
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
fn viewer(cx: &mut App, id: TabId) -> Option<&mut Viewer> {
    tab_mut(cx, id).text_mut()?.reading.viewer.as_mut()
}
fn change(cx: &mut Context<WorkspaceWindow>, id: TabId, step: isize, still: bool) {
    let t = theme(cx);
    let Some(s) = tab_mut(cx, id).text_mut() else {
        return;
    };
    let Some(v) = &s.reading.viewer else { return };
    let f = s.file.borrow();
    let Some(doc) = &f.preview.md else { return };
    let mut refs = vec![];
    images(&doc.blocks, &mut refs);
    refs.retain(|(_, url)| local(&f, url, t, still).is_some());
    let Some(index) = refs.iter().position(|(r, _)| r.start == v.asset.raw.start) else {
        return;
    };
    let (raw, url) = &refs[(index as isize + step).rem_euclid(refs.len() as isize) as usize];
    let source = local(&f, url, t, still).unwrap();
    s.reading.viewer = Some(Viewer::new(Asset {
        key: source.request(0., 1.),
        raw: raw.clone(),
        copy: Arc::from(f.buf.text().get(raw.clone()).unwrap_or(url)),
    }));
}
impl WorkspaceWindow {
    pub fn markdown_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.nav.reading() else {
            return false;
        };
        let still = cx.reduce_motion() || prefs(cx).reduce_motion;
        let Some(s) = tab_mut(cx, id).text_mut() else {
            return false;
        };
        if s.reading.viewer.is_some() {
            match key {
                "escape" => {
                    s.reading.viewer = None;
                    w.focus(&self.focus, cx);
                }
                "left" => change(cx, id, -1, still),
                "right" => change(cx, id, 1, still),
                _ => {}
            }
        } else if key != "escape" || s.reading.menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }
    pub(super) fn media_layer(&self, id: TabId, w: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let still = cx.reduce_motion() || prefs(cx).reduce_motion;
        let s = tab(cx, id).text()?;
        let v = s.reading.viewer.as_ref()?;
        let epoch = s.file.borrow().preview.media_epoch;
        let b = s.flow.list.viewport_bounds();
        let mut asset = v.asset.clone();
        let pan = v.pan;
        let zoom = v.zoom;
        let source = asset.key.source.themed(t);
        asset.key.source = source.clone();
        let base = mm::peek(cx, &asset.key);
        let mut btns = row()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(t.elevated)
            .shadow_md();
        let is_local = matches!(source.content, Content::Local(..));
        let mut layer = div()
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .bg(t.canvas)
            .cursor(CursorStyle::OpenHand);
        match base {
            Some(Ok(mut r)) => {
                let m = r.metrics;
                let scale = zoom.unwrap_or_else(|| fit(m, b));
                let target = source.request(m.width * scale, w.scale_factor());
                if !is_bitmap(&source) && target != asset.key {
                    match mm::peek(cx, &target) {
                        Some(Ok(sharp)) => r = sharp,
                        None => mm::submit(cx, id, epoch, vec![target], true),
                        _ => {}
                    }
                }
                let (width, height) = (m.width * scale, m.height * scale);
                let center = b.center() + pan - b.origin;
                layer = layer
                    .child(
                        picture(&asset, &r, width, height, true)
                            .absolute()
                            .left(center.x - px(width / 2.))
                            .top(center.y - px(height / 2.)),
                    )
                    .on_scroll(cx.listener(move |_, e: &gpui::ScrollEvent, _, cx| {
                        if let Some(v) = viewer(cx, id) {
                            let step = f32::from(e.delta.pixel_delta(px(28.)).y) * 0.006;
                            let next = (scale * step.clamp(-0.7, 0.7).exp()).clamp(0.002, 32.);
                            v.pan = zoom_pan(v.pan, e.position - b.center(), next / scale);
                            v.zoom = Some(next);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, e: &gpui::MouseDownEvent, _, cx| {
                            if let Some(v) = viewer(cx, id) {
                                v.drag = Some(e.position);
                            }
                            cx.stop_propagation();
                        }),
                    )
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
                    }));
                btns = btns.child(slider(id, scale, t, cx).when(app(cx).test, |d| {
                    d.child(self.probe_exact(crate::smoke::MD_ZOOM))
                }));
                btns = btns.child(
                    div()
                        .text_size(ui_size(12.))
                        .text_color(t.muted)
                        .child(format!("{:.0}%", scale * 100.)),
                );
            }
            Some(Err(msg)) => layer = layer.flex().items_center().justify_center().child(msg),
            None => mm::submit(cx, id, epoch, vec![asset.key.clone()], true),
        }
        for (i, label) in [
            "‹",
            "›",
            tr("适应窗口"),
            "1:1",
            if is_local {
                tr("复制图片引用")
            } else {
                tr("复制源码")
            },
            "×",
        ]
        .into_iter()
        .enumerate()
        {
            if i < 2 && !is_local {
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
                    .text_size(ui_size(if i <= 1 || i == 5 { 18. } else { 12. }))
                    .text_color(t.ink)
                    .hover(move |d| d.bg(t.soft))
                    .child(label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        match i {
                            0 | 1 => change(cx, id, if i == 0 { -1 } else { 1 }, still),
                            2 | 3 => {
                                if let Some(v) = viewer(cx, id) {
                                    v.zoom = (i == 3).then_some(1.);
                                    v.pan = Point::default();
                                }
                            }
                            4 => copy(value.clone(), cx),
                            _ => {
                                this.markdown_key("escape", w, cx);
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        Some(
            layer.child(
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
