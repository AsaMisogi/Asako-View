//! SVG 与普通图片共用相机、手势和小地图；区别只在于像素来自内存矢量树。
//! 每个标签最多保留一张概览和一块视口细节。永远不把细节叠在透明概览之上。
use super::*;
use asakoview_core::config::PictureGround;
use asakoview_image::SvgDocument;
use asakoview_text::tree_doc::Problem;
use text_view::{strip, tool};

pub(crate) struct Vector {
    tree: SvgDocument,
    preview: image::RgbaImage,
}
impl Vector {
    pub(crate) fn parse(xml: &str) -> Result<Self, Problem> {
        let load = || -> anyhow::Result<Self> {
            let tree = SvgDocument::read(xml)?;
            let (w, h) = tree.size();
            // 概览只供动画与小地图。最终细节始终由视口决定，不受概览边长影响。
            let k = (1536. / w.max(h)) as f32;
            let preview = tree.region(
                [k, 0., 0., k, 0., 0.],
                (w * k as f64).round().max(1.) as u32,
                (h * k as f64).round().max(1.) as u32,
                0,
            )?;
            Ok(Self { tree, preview })
        };
        load().map_err(|e| {
            let pos = e
                .downcast_ref::<roxmltree::Error>()
                .map(|e| e.pos())
                .unwrap_or(roxmltree::TextPos::new(1, 1));
            let (line, column) = (pos.row as usize, pos.col as usize);
            let start = xml
                .split_inclusive('\n')
                .take(line.saturating_sub(1))
                .map(str::len)
                .sum::<usize>();
            let byte = start
                + xml[start..]
                    .chars()
                    .take(column.saturating_sub(1))
                    .map(char::len_utf8)
                    .sum::<usize>();
            Problem {
                line,
                column,
                byte,
                message: "无法解析静态 SVG",
            }
        })
    }
}
#[derive(Clone, Copy, PartialEq)]
struct Crop {
    orientation: Orientation,
    zoom: f64,
    x: f64,
    y: f64,
    w: u32,
    h: u32,
}
impl Crop {
    /// 物理像素坐标先与图像相交，避免自由平移到空白区时产生零尺寸任务。
    fn visible(
        c: &Camera,
        orientation: Orientation,
        mut r: Rect,
        rotation: affine::Rotation,
    ) -> Option<Self> {
        let v = rotation.viewport(r, c.screen);
        r.x -= v.x;
        r.y -= v.y;
        let axis = |start: f64, span: f64, screen: f64| {
            let begin = (-start * c.dpi).floor().max(0.);
            let end = ((screen - start).min(span) * c.dpi).ceil();
            (begin, (end - begin) as u32)
        };
        let (x, w) = axis(r.x, r.w, v.w);
        let (y, h) = axis(r.y, r.h, v.h);
        (w > 0 && h > 0).then_some(Self {
            orientation,
            zoom: c.zoom,
            x,
            y,
            w,
            h,
        })
    }
    fn render(self, tree: &SvgDocument) -> anyhow::Result<image::RgbaImage> {
        let o = self.orientation;
        let z = self.zoom;
        let (width, height) = tree.size();
        // 先在整图坐标系旋转和镜像，再减局部原点，避免相邻窗口翻转轴不一致。
        let (w, h) = (width * z, height * z);
        let (mut a, mut b, mut c, mut d, mut x, mut y) = match o.turns % 4 {
            0 => (z, 0., 0., z, 0., 0.),
            1 => (0., z, -z, 0., h, 0.),
            2 => (-z, 0., 0., -z, w, h),
            _ => (0., -z, z, 0., 0., w),
        };
        if o.mirror_x {
            a = -a;
            c = -c;
            x = if o.turns % 2 == 0 { w } else { h } - x;
        }
        if o.mirror_y {
            b = -b;
            d = -d;
            y = if o.turns % 2 == 0 { h } else { w } - y;
        }
        tree.region(
            [a, b, c, d, x - self.x, y - self.y].map(|n| n as f32),
            self.w,
            self.h,
            48,
        )
    }
}
#[derive(Default)]
pub(crate) struct VectorView {
    pub(in crate::picture) camera: Camera,
    pub(in crate::picture) free_angle_deg: f32,
    pub(in crate::picture) orientation: Orientation,
    pub(crate) ground: Option<PictureGround>,
    current: Option<Arc<Vector>>,
    overview: Option<Image>,
    detail: Option<(Crop, Image)>,
    pending: Option<(Crop, gpui::Task<()>)>,
    failed: Option<Crop>,
}
impl VectorView {
    #[cfg(test)]
    pub(crate) fn probe(&self) -> (f64, XY, bool) {
        (self.camera.zoom, self.camera.center, self.detail.is_some())
    }
    pub(super) fn overview(&self) -> Option<&Image> {
        self.overview.as_ref()
    }
    pub(crate) fn release(&mut self, cx: &mut App) {
        self.pending = None;
        if let Some(img) = self.overview.take() {
            cx.drop_image(img, None);
        }
        if let Some((_, img)) = self.detail.take() {
            cx.drop_image(img, None);
        }
        self.current = None;
    }
}
/// 停稳再光栅化。替换任务时撤销旧接收端；迟到结果还须核对树身份、方向和取景框。
fn paint(
    id: TabId,
    area: Bounds<Pixels>,
    pan: Option<XY>,
    drag: bool,
    sampling: gpui::ImageSamplingMode,
    w: &mut Window,
    cx: &mut App,
) {
    let owner = tab(cx, id).owner;
    let mut v = std::mem::take(&mut tab_mut(cx, id).text_mut().unwrap().vector);
    let doc = tab(cx, id)
        .text()
        .unwrap()
        .file
        .borrow()
        .preview
        .svg
        .clone();
    if let Some(doc) = doc {
        if v.current.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &doc)) {
            v.camera.invalidate_image();
            v.release(cx);
            v.current = Some(doc.clone());
            v.failed = None;
            v.overview = Some(raster::texture(v.orientation.apply(doc.preview.clone())));
            w.refresh();
        }
        let c = &mut v.camera;
        // 仅使用 GPUI 实际布局后的客户区，分栏或 DPI 变化不需要估算工具栏高度。
        let (mut iw, mut ih) = doc.tree.size();
        if v.orientation.turns % 2 != 0 {
            std::mem::swap(&mut iw, &mut ih);
        }
        let screen = (
            f32::from(area.size.width) as f64,
            f32::from(area.size.height) as f64,
        );
        let origin = xy(area.origin);
        let dpi = w.scale_factor() as f64;
        let rotation = affine::Rotation::new(v.free_angle_deg);
        let extent = rotation.extent((iw, ih));
        if (c.extent, c.screen, c.origin, c.dpi) != (extent, screen, origin, dpi) {
            w.refresh();
        }
        c.origin = origin;
        c.arrange(extent, screen, dpi, c.fit_margin);
        c.sample(Instant::now());
        if c.chase.is_some() {
            w.request_animation_frame();
        }
        let r = rotation.source(c.rect_at(pan.unwrap_or(c.center)), (iw, ih));
        let opts = rotation.options(r.bounds(area.origin).center(), w.scale_factor(), sampling);
        let crop = Crop::visible(c, v.orientation, r, rotation);
        let stable = !drag && c.chase.is_none() && !frame::tracking(w);
        if let Some((key, img)) = v
            .detail
            .as_ref()
            .filter(|(k, _)| stable && Some(*k) == crop)
        {
            let origin = area.origin
                + point(
                    px((r.x + key.x / dpi) as f32),
                    px((r.y + key.y / dpi) as f32),
                );
            let b = Bounds::new(
                origin,
                size(
                    px((key.w as f64 / dpi) as f32),
                    px((key.h as f64 / dpi) as f32),
                ),
            );
            let _ =
                w.paint_image_with_options(b, b, Default::default(), img.clone(), 0, false, opts);
        } else if let Some(img) = &v.overview {
            let b = Bounds::new(
                area.origin + point(px(r.x as f32), px(r.y as f32)),
                size(px(r.w as f32), px(r.h as f32)),
            );
            let _ =
                w.paint_image_with_options(b, b, Default::default(), img.clone(), 0, false, opts);
        }
        if !stable || v.pending.as_ref().is_some_and(|(k, _)| Some(*k) != crop) {
            v.pending = None;
        }
        if stable
            && let Some(key) = crop
            && v.pending.is_none()
            && crop != v.failed
            && !v.detail.as_ref().is_some_and(|(k, _)| *k == key)
        {
            v.pending = Some((
                key,
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(42))
                        .await;
                    let source = doc.clone();
                    let result = cx
                        .background_spawn(
                            async move { key.render(&source.tree).map(raster::texture) },
                        )
                        .await;
                    cx.update(|cx| {
                        let Some(s) = state(cx).sessions.get_mut(&id).and_then(TabEntry::text_mut)
                        else {
                            return;
                        };
                        let v = &mut s.vector;
                        if !v.current.as_ref().is_some_and(|d| Arc::ptr_eq(d, &doc))
                            || !v.pending.as_ref().is_some_and(|(k, _)| *k == key)
                        {
                            return;
                        }
                        v.pending = None;
                        match result {
                            Ok(img) => {
                                if let Some((_, old)) = v.detail.replace((key, img)) {
                                    cx.drop_image(old, None);
                                }
                            }
                            Err(_) => v.failed = Some(key),
                        }
                        cx.notify(owner);
                    });
                }),
            ));
        }
    }
    tab_mut(cx, id).text_mut().unwrap().vector = v;
}
impl WorkspaceWindow {
    pub(crate) fn vector_command(&mut self, id: TabId, cmd: Cmd, cx: &mut Context<Self>) -> bool {
        use Cmd::*;
        let instant = cx.reduce_motion() || prefs(cx).reduce_motion;
        let keep = prefs(cx).pictures.keep_rotation_zoom;
        let s = tab_mut(cx, id).text_mut().unwrap();
        let v = &mut s.vector;
        match cmd {
            Fit(_) | Zoom(1.) => self.choose_document_zoom(id, cmd, None, cx),
            Zoom(z) => v.camera.absolute(z),
            Scale(k) => v.camera.step(k, instant),
            Rotate | PictureTool(Tool::Left | Tool::FlipX | Tool::FlipY) => {
                if matches!(cmd, PictureTool(Tool::FlipX | Tool::FlipY)) {
                    v.free_angle_deg = -v.free_angle_deg;
                }
                match cmd {
                    PictureTool(Tool::FlipX) => v.orientation.mirror_x ^= true,
                    PictureTool(Tool::FlipY) => v.orientation.mirror_y ^= true,
                    _ => v.orientation.turn(cmd == Rotate),
                }
                v.camera
                    .change_image(keep || !matches!(cmd, Rotate | PictureTool(Tool::Left)));
                let mut view = std::mem::take(v);
                view.release(cx);
                tab_mut(cx, id).text_mut().unwrap().vector = view;
            }
            Minimap => {
                set_pref_leaf(cx, "pictures.minimap", !prefs(cx).pictures.minimap);
                app(cx).save();
            }
            PictureEdit => {
                // 只交付当前内存 XML 的独立快照；编辑器原有 format.accepts 与
                // persist_noclobber 继续保证只导出光栅副本，不会改写矢量原件。
                let snapshot = {
                    let f = s.file.borrow();
                    (
                        f.title(),
                        f.buf.text().to_owned(),
                        f.path
                            .as_deref()
                            .and_then(Path::parent)
                            .unwrap_or(Path::new("."))
                            .to_owned(),
                    )
                };
                cx.spawn(async move |this, cx| {
                    let job = cx
                        .background_spawn(async move {
                            let dir = tempfile::tempdir()?;
                            let path = dir.path().join(snapshot.0);
                            std::fs::write(&path, snapshot.1)?;
                            Ok::<_, std::io::Error>((path, dir))
                        })
                        .await;
                    match job {
                        Ok((path, dir)) => {
                            cx.update(|cx| EditRequest::Snapshot(path, dir, snapshot.2).open(cx))
                        }
                        Err(err) => {
                            let _ = this
                                .update(cx, |v, cx| v.notify(trf!("导出失败：{err:#}", [err]), cx));
                        }
                    }
                })
                .detach();
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    pub(crate) fn vector_body(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
        frame: &mut anim::Frame,
    ) -> Div {
        use Cmd::*;
        let t = theme(cx);
        zoom::ensure_policy(id, cx);
        let p = prefs(cx).pictures.clone();
        let s = tab_mut(cx, id).text_mut().unwrap();
        let v = &mut s.vector;
        let c = &mut v.camera;
        c.confined = p.confined;
        let margin = !self.app_fullscreen() && p.fit_margin;
        if c.fit_margin != margin && c.zoom > 0. {
            c.arrange(c.extent, c.screen, c.dpi, margin);
        }
        c.fit_margin = margin;
        let ground = v.ground.unwrap_or(p.ground);
        if c.confined && c.zoom > 0. {
            c.constrain();
        }
        let zoom = c.zoom;
        let show_map = !self.app_fullscreen()
            && p.minimap
            && c.screen.0 > 400.
            && c.screen.1 > 230.
            && (c.rect().w > c.screen.0 + 1. || c.rect().h > c.screen.1 + 1.);
        let err = s.file.borrow().preview.problem.clone();
        let drag =
            matches!(self.drag,Some(Drag::Picture(Grab::Map(tab,..)|Grab::Pan(tab,..))) if tab==id);
        if drag && !frame.reduced {
            w.request_animation_frame();
        }
        let pan =
            if drag && !frame.reduced && matches!(self.drag, Some(Drag::Picture(Grab::Pan(..)))) {
                self.pan_samples.at(frame.now)
            } else {
                None
            };
        let mut page = col()
            .relative()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .h_full()
            .overflow_hidden();
        if let Some(e) = err {
            page = page.child(
                strip("svg-error", t)
                    .child(trf!(
                        "第 {} 行，第 {} 列 · {}　定位源码",
                        e.line,
                        e.column,
                        tr(e.message)
                    ))
                    .text_color(t.accent)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.show_source_at(id, e.byte, w, cx);
                    })),
            );
        }
        page = page.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .cursor(if drag {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
                .on_mouse_down(MouseButton::Left, cx.listener(Self::picture_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::picture_down))
                .on_scroll(cx.listener(Self::picture_scroll))
                .on_pinch(cx.listener(move |this, e: &gpui::PinchEvent, _, cx| {
                    if e.phase == gpui::TouchPhase::Moved {
                        let (x, y) = xy(e.position);
                        let c = camera_mut(tab_mut(cx, id));
                        c.wheel(1. + e.delta as f64, (x - c.origin.0, y - c.origin.1), true);
                        this.manual_zoom(id, cx);
                        cx.notify();
                    }
                }))
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |area, _, w, cx| {
                            paint_view_ground(ground, area, w, t, cx);
                            paint(id, area, pan, drag, sampling::gpu(p.sampling), w, cx);
                        },
                    )
                    .size_full(),
                )
                .when(show_map, |r| r.child(self.picture_map(id, vec![], cx))),
        );
        if !self.app_fullscreen() && !self.frame.bare {
            let mut bar = strip("svg-actions", t).child(
                div()
                    .px_2()
                    .text_color(t.accent)
                    .child(format!("{:.0}%", zoom * 100.)),
            );
            for (label, cmd) in [
                ("−", Scale(0.8)),
                ("+", Scale(1.25)),
                ("1:1", Zoom(1.)),
                (tr("适应窗口"), Fit(false)),
                (tr("适应宽度"), Fit(true)),
                (tr("向左旋转"), PictureTool(Tool::Left)),
                (tr("向右旋转"), Rotate),
                (tr("自由旋转"), PictureTool(Tool::FreeRotate)),
                (tr("缩放采样"), PictureTool(Tool::Sampling)),
                (tr("水平翻转"), PictureTool(Tool::FlipX)),
                (tr("垂直翻转"), PictureTool(Tool::FlipY)),
                (tr("小地图"), Minimap),
                (tr("编辑副本"), PictureEdit),
            ] {
                bar = bar.child(tool(
                    label,
                    (cmd == Minimap && p.minimap) || camera(tab(cx, id)).active(cmd),
                    cx,
                    move |this, w, cx| this.act(cmd, w, cx),
                ));
            }
            for (label, g) in [
                (tr("透明底"), PictureGround::Transparent),
                (tr("暗色透明底"), PictureGround::DarkTransparent),
                (tr("纯白"), PictureGround::White),
                (tr("纯黑"), PictureGround::Black),
                (tr("主题色"), PictureGround::Theme),
            ] {
                bar = bar.child(tool(label, ground == g, cx, move |_, _, cx| {
                    tab_mut(cx, id).text_mut().unwrap().vector.ground = Some(g)
                }));
            }
            bar = bar.child(tool(
                tr("纸面颜色预设"),
                matches!(ground, PictureGround::Paper(_)),
                cx,
                move |v, w, cx| v.local_ground_menu(false, ground, w, cx),
            ));
            page = page.child(bar);
        }
        page
    }
}
