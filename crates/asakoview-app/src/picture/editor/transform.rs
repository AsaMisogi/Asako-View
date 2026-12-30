//! 位移只改变姿态，不把历史笔迹当动画帧重放。工作线程只拿不可变文档；
//! 松手先封住最新位置，再由原始文档精确落笔。任何后台结果都必须持有本手势票据。
use super::*;
use engine::{LayerSet, compose::PixelRect, doc::Bitmap};

#[derive(Clone)]
enum Target {
    Object,
    Pixels {
        area: PixelSelection,
        lifted: Option<FloatingSelection>,
        unlock: bool,
        manual: bool,
    },
}
pub(super) struct TransformPreview {
    target: Target,
    start: Area,
    pub rect: Area,
    token: Arc<()>,
    running: bool,
    prepared: Option<Prepared>,
    shown: Option<Area>,
    pub released: bool,
}
impl TransformPreview {
    pub(super) fn delta(&self) -> XY {
        (self.rect.x - self.start.x, self.rect.y - self.start.y)
    }
}
#[derive(Clone)]
struct Prepared {
    doc: EditDocument,
    layer: LayerId,
    dependent: bool,
    // 小于 100% 的源层必须先在层内叠合，再应用一次图层透明度。
    inside: bool,
}

pub(super) fn union(a: Area, b: Area) -> Area {
    Area::between(
        (a.x.min(b.x), a.y.min(b.y)),
        (a.right().max(b.right()), a.bottom().max(b.bottom())),
    )
}
fn extent(d: &EditDocument, l: &Layer) -> Result<Area> {
    let mut r = d.layer_bounds(l.id()).context(tr("请先选择图层"))?;
    if let LayerKind::Shape(s) = l.kind() {
        r = s.bounds();
    }
    if let LayerKind::Text(_) = l.kind() {
        r = l.text_layout()?.bounds;
    }
    if let LayerKind::Bitmap(_) = l.kind() {
        for (x, y) in l.raster().tile_keys() {
            r = union(r, Area::new((x * 256) as f64, (y * 256) as f64, 256., 256.));
        }
    }
    Ok(r.expand(2.))
}
fn offset(a: Area, b: Area) -> (i32, i32) {
    ((b.x - a.x).round() as i32, (b.y - a.y).round() as i32)
}

impl Target {
    fn lift(&mut self, d: &mut EditDocument, src: &EditSource) -> Result<()> {
        if let Target::Pixels {
            area,
            lifted,
            unlock,
            ..
        } = self
        {
            if *unlock {
                d.set_locked(d.current()?.id(), false)?;
            }
            if lifted.is_none() {
                *lifted = Some(area.float(d, src)?);
            }
        }
        Ok(())
    }
    fn exact(&self, mut d: EditDocument, start: Area, rect: Area) -> Result<EditDocument> {
        if let Target::Pixels {
            lifted: Some(f), ..
        } = self
        {
            let mut f = f.clone();
            f.delta = offset(start, rect);
            f.commit(&mut d)?;
        } else {
            d.resize_layer(d.current()?.id(), rect)?;
        }
        Ok(d)
    }
    fn prepare(&self, mut doc: EditDocument, src: &EditSource) -> Result<Prepared> {
        let l = doc.current()?;
        let id = l.id();
        let opacity = l.opacity();
        // 一次覆盖所有可能目的地，而非只查原位置：拖进远端的打码区也绝不能绕开滤镜。
        let inside = matches!(self, Self::Pixels { .. }) && opacity < 1.;
        let dependent = inside
            || matches!(l.kind(), LayerKind::Effect(_))
            || engine::has_upper_dependency(&doc, id, Area::canvas(doc.dimensions()))?;
        let index = doc.layers().iter().position(|l| l.id() == id).unwrap();
        let layer = if let Target::Pixels {
            lifted: Some(f), ..
        } = self
            && !inside
        {
            f.original_area().delete(&mut doc)?;
            let target = doc.add("", LayerKind::Bitmap(f.bitmap().clone()));
            doc.reorder(target, index + 1)?;
            target
        } else if dependent
            && matches!(self, Self::Object)
            && matches!(l.kind(), LayerKind::Paint | LayerKind::Bitmap(_))
        {
            // 依赖代理只在进入时烘焙一次，替身无笔迹，后续仅改变 offset。
            let r = PixelRect::clipped(extent(&doc, l)?, doc.dimensions())
                .context(tr("选区在画布之外"))?;
            let raw = engine::render_region(&doc, src, r, LayerSet::Raw(id), || true)?;
            let b = Bitmap::new(raw, (r.x as i32, r.y as i32)).context(tr("选区中没有可见像素"))?;
            doc.delete(id)?;
            let target = doc.add("", LayerKind::Bitmap(b));
            doc.set_opacity(target, opacity)?;
            doc.reorder(target, index)?;
            target
        } else {
            id
        };
        Ok(Prepared {
            doc,
            layer,
            dependent,
            inside,
        })
    }
}

/// 后台一次交付一组有序平面。静态平面用输出坐标，活动平面用原图坐标，
/// 由同一个 Stage 处理构图、翻转、DPI 及相机变化。
struct Plane {
    image: Image,
    area: Area,
}
pub(super) struct Scene {
    below: Plane,
    // 顶层平移只重算原位置的小窗口，其余区域直接复用已经显示的合成瓦片。
    pub(super) patch: Option<Area>,
    active: Option<Plane>,
    above: Option<Plane>,
    start: Area,
    rect: Area,
}
pub(super) fn affine_image(
    w: &mut Window,
    image: &Image,
    map: impl Fn(XY) -> Point<Pixels>,
    nearest: bool,
) {
    let dpi = w.scale_factor();
    let a = map((0., 0.));
    let b = map((1., 0.)) - a;
    let c = map((0., 1.)) - a;
    let f = |v: Pixels| f32::from(v) * dpi;
    let opt = gpui::ImagePaintOptions {
        transformation: gpui::TransformationMatrix {
            rotation_scale: [[f(b.x), f(c.x)], [f(b.y), f(c.y)]],
            translation: [f(a.x), f(a.y)],
        },
        sampling: if nearest {
            gpui::ImageSamplingMode::Nearest
        } else {
            gpui::ImageSamplingMode::Bilinear
        },
    };
    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1. / dpi), px(1. / dpi)));
    let _ = w.paint_image_with_options(
        bounds,
        bounds,
        Default::default(),
        image.clone(),
        0,
        false,
        opt,
    );
}
impl Scene {
    pub(super) fn merged(
        doc: &EditDocument,
        src: &EditSource,
        view: Area,
        scale: f64,
        live: &impl Fn() -> bool,
    ) -> Result<Self> {
        let below = plane(doc, src, view, scale, LayerSet::All, live)?;
        Ok(Self {
            below,
            active: None,
            above: None,
            start: view,
            rect: view,
            patch: None,
        })
    }
    pub(super) fn paint(&self, s: &Stage, w: &mut Window) {
        let draw = |w: &mut Window, p: &Plane, moving: bool| {
            let a = p.area;
            affine_image(
                w,
                &p.image,
                |(u, v)| {
                    let x = a.x + u * a.w;
                    let y = a.y + v * a.h;
                    if moving {
                        s.project((
                            self.rect.x + (x - self.start.x) * self.rect.w / self.start.w,
                            self.rect.y + (y - self.start.y) * self.rect.h / self.start.h,
                        ))
                    } else {
                        s.screen((x, y))
                    }
                },
                false,
            );
        };
        draw(w, &self.below, false);
        if let Some(p) = &self.active {
            draw(w, p, true)
        }
        if let Some(p) = &self.above {
            draw(w, p, false)
        }
    }
    pub(super) fn retire(self, out: &mut Vec<Image>) {
        out.push(self.below.image);
        out.extend(self.active.map(|p| p.image));
        out.extend(self.above.map(|p| p.image));
    }
}

fn plane(
    doc: &EditDocument,
    src: &EditSource,
    area: Area,
    scale: f64,
    layers: LayerSet<'_>,
    live: &impl Fn() -> bool,
) -> Result<Plane> {
    let size = doc.composition.transform(doc.dimensions())?.output_size;
    // 限制单面纹理边长，避免高倍率时为屏外物体分配整张 8K 贴图。
    let scale = scale.min(2048. / area.w.max(area.h)).min(1.);
    let dims = compose::scaled_size(size, scale)?;
    let sx = dims.0 as f64 / size.0 as f64;
    let sy = dims.1 as f64 / size.1 as f64;
    let r = PixelRect::clipped(
        Area::new(area.x * sx, area.y * sy, area.w * sx, area.h * sy),
        dims,
    )
    .context(tr("选区在画布之外"))?;
    let image = engine::render_layers_tile(doc, src, r, scale, layers, live)?;
    Ok(Plane {
        image: raster::texture(image),
        area: Area::new(
            r.x as f64 / sx,
            r.y as f64 / sy,
            r.w as f64 / sx,
            r.h as f64 / sy,
        ),
    })
}
impl Prepared {
    fn render(
        &self,
        src: &EditSource,
        view: Area,
        scale: f64,
        pose: (Area, Area),
        reuse: bool,
        live: &impl Fn() -> bool,
    ) -> Result<Scene> {
        let (start, rect) = pose;
        let mut d = self.doc.clone();
        let id = self.layer;
        if self.dependent {
            if !self.inside {
                if let LayerKind::Bitmap(b) = d.layer(id)?.kind() {
                    let (x, y) = offset(start, rect);
                    d.move_bitmap(id, (b.offset.0 + x, b.offset.1 + y))?;
                } else {
                    d.resize_layer(id, rect)?
                }
            }
            return Scene::merged(&d, src, view, scale, live);
        }
        let area = extent(&d, d.layer(id)?)?;
        let top = d.layers().last().is_some_and(|l| l.id() == id);
        let transform = d.composition.transform(d.dimensions())?;
        let patch = if top && reuse {
            transform
                .forward
                .bounds(area)
                .expand(2. / scale)
                .intersect(view)
        } else {
            None
        };
        let below = if d.composition.fill == CanvasFill::Transparent {
            plane(
                &d,
                src,
                patch.unwrap_or(view),
                scale,
                LayerSet::Below(id),
                live,
            )?
        } else {
            // 分组输出在扩画区是透明的；非透明底色要由最底下的完整合成负责。
            let mut lower = d.clone();
            for l in d.layers().iter().rev() {
                lower.set_visible(l.id(), false)?;
                if l.id() == id {
                    break;
                }
            }
            plane(
                &lower,
                src,
                patch.unwrap_or(view),
                scale,
                LayerSet::All,
                live,
            )?
        };
        let patch = patch.map(|_| below.area);
        let above = if top {
            None
        } else {
            Some(plane(&d, src, view, scale, LayerSet::Above(id), live)?)
        };
        d.composition = Default::default();
        let active = Some(plane(&d, src, area, scale, LayerSet::Only(&[id]), live)?);
        Ok(Scene {
            below,
            active,
            above,
            start,
            rect,
            patch,
        })
    }
}

impl Editor {
    fn pose(&mut self, target: Target, start: Area, rect: Area) {
        if self.motion.is_none() {
            self.tiles.drop_proxy();
        }
        let m = self.motion.get_or_insert_with(|| TransformPreview {
            target,
            start,
            rect,
            token: Arc::new(()),
            running: false,
            prepared: None,
            shown: None,
            released: false,
        });
        m.rect = rect;
        if let Some(scene) = &mut self.tiles.proxy
            && m.prepared.as_ref().is_some_and(|p| !p.dependent)
        {
            scene.rect = rect;
        }
    }
    pub(super) fn object_pose(&mut self, start: Area, mut rect: Area) -> Result<()> {
        let l = self.base.as_ref().unwrap().current()?;
        // 内核对画笔和贴图只有平移语义，控制框不能假装它们会被重采样。
        if matches!(l.kind(), LayerKind::Paint | LayerKind::Bitmap(_)) {
            rect.w = start.w;
            rect.h = start.h;
            if matches!(l.kind(), LayerKind::Bitmap(_)) {
                rect.x = rect.x.round();
                rect.y = rect.y.round();
            }
        }
        self.pose(Target::Object, start, rect);
        Ok(())
    }
    pub(super) fn pixel_pose(&mut self, delta: (i32, i32)) -> Result<()> {
        let area = self.selection.clone().context(tr("请先框选"))?;
        let start = area.bounds().context(tr("请先框选"))?;
        let manual = self.floating.is_some();
        self.check_pixels(self.unlock_move)?;
        self.pose(
            Target::Pixels {
                area,
                lifted: self.floating.clone(),
                unlock: self.unlock_move,
                manual,
            },
            start,
            start.translate(delta.0 as f64, delta.1 as f64),
        );
        Ok(())
    }
    pub(super) fn moving_area(&self) -> Option<PixelSelection> {
        if let Some(m) = &self.motion
            && let Target::Pixels { area, .. } = &m.target
        {
            let (x, y) = offset(m.start, m.rect);
            return area.translated(x, y).ok();
        }
        self.floating
            .as_ref()
            .and_then(|f| f.pixel_area().ok())
            .or_else(|| self.selection.clone())
    }
    pub(super) fn cancel_motion(&mut self) {
        if self.motion.take().is_some() {
            self.tiles.drop_proxy();
        }
    }
    pub(super) fn end_motion(&mut self) -> Result<()> {
        let Some(m) = &mut self.motion else {
            return Ok(());
        };
        if m.start == m.rect {
            self.cancel_motion();
            if let Some(f) = &mut self.floating {
                f.delta = (0, 0);
                self.discard_draft();
            }
            return Ok(());
        }
        // 简单矢量框没有历史重放，松手同步改一次元数据。像素、画笔蒙版走后台。
        if matches!(m.target, Target::Object)
            && matches!(
                self.base.as_ref().unwrap().current()?.kind(),
                LayerKind::Shape(_)
                    | LayerKind::Text(_)
                    | LayerKind::Effect(Effect {
                        mask: EffectMask::Rectangle(_) | EffectMask::Ellipse(_),
                        ..
                    })
            )
        {
            let m = self.motion.take().unwrap();
            let d = m
                .target
                .exact(self.base.clone().unwrap(), m.start, m.rect)?;
            return self.finish_motion(m, d);
        }
        m.released = true;
        Ok(())
    }
    fn finish_motion(&mut self, m: TransformPreview, d: EditDocument) -> Result<()> {
        let scene = self.tiles.proxy.take();
        if let Target::Pixels {
            lifted: Some(mut f),
            manual,
            ..
        } = m.target
        {
            f.delta = offset(m.start, m.rect);
            if manual {
                self.floating = Some(f);
                self.set_draft(d);
            } else {
                let sel = f.pixel_area()?;
                self.tiles.changed(self.base.as_ref(), &d);
                self.commit_pixels(d, sel)?;
            }
        } else {
            self.tiles.changed(self.base.as_ref(), &d);
            self.commit(d)?;
            self.sync_object();
        }
        // 保持最后一个一致代理，直到精确组整个 ready，不能先闪回原位。
        self.tiles.proxy = scene;
        Ok(())
    }
}

/// 每次至多一份运行任务和一个最新姿态。依赖组可以整帧前进，但松手后不再发布中间帧。
pub(super) fn pump(id: TabId, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(m) = &mut e.motion else { return };
    if m.running
        || !m.released
            && (m.shown == Some(m.rect) || m.prepared.as_ref().is_some_and(|p| !p.dependent))
    {
        return;
    }
    let mut target = m.target.clone();
    let mut d = e.base.clone().unwrap();
    let src = e.preview.as_ref().unwrap().full.clone();
    let (rev, rect, start, released) = (e.revision, m.rect, m.start, m.released);
    let view = e.stage.view.intersect(&e.stage.frame);
    let area = Area::between(
        e.stage.canvas(view.origin),
        e.stage.canvas(view.bottom_right()),
    );
    let scale = e.stage.zoom.min(1.) as f64;
    let reuse = e.tiles.ready && e.floating.is_none();
    let prepared = m.prepared.clone();
    let token = Arc::downgrade(&m.token);
    let live = token.clone();
    m.running = true;
    let job = cx.background_spawn(async move {
        let valid = || live.strong_count() > 0;
        target.lift(&mut d, &src)?;
        if released {
            return Ok::<_, anyhow::Error>((target.exact(d, start, rect)?, target, None));
        }
        let prep = match prepared {
            Some(p) => p,
            None => target.prepare(d.clone(), &src)?,
        };
        let mut frame = prep.clone();
        if prep.inside {
            frame.doc = target.exact(d.clone(), start, rect)?;
        }
        let scene = frame.render(&src, area, scale, (start, rect), reuse, &valid)?;
        Ok((d, target, Some((prep, scene))))
    });
    cx.spawn(async move |cx| {
        let result = job.await;
        cx.update(|cx| {
            if token.strong_count() == 0 {
                return;
            }
            let Some(e) = pending(cx, id, rev) else {
                return;
            };
            let Some(m) = e.motion.as_mut() else { return };
            m.running = false;
            let result = match result {
                Ok((_, target, Some((prep, mut scene)))) => {
                    if !m.released {
                        if !prep.dependent {
                            scene.rect = m.rect;
                        }
                        e.tiles.drop_proxy();
                        e.tiles.proxy = Some(scene);
                        m.shown = Some(rect);
                    }
                    m.prepared = Some(prep);
                    m.target = target;
                    pump(id, cx);
                    Ok(())
                }
                Ok((d, target, None)) => {
                    let mut m = e.motion.take().unwrap();
                    m.target = target;
                    e.finish_motion(m, d)
                }
                Err(err) => {
                    e.cancel_motion();
                    e.gesture = None;
                    Err(err)
                }
            };
            finish(id, rev, result, cx);
        });
    })
    .detach();
}

/// 直接验证大图拖动的工作量边界，不以不稳定的 CI 计时作为正确性依据。
#[test]
fn drag_8k_ink_keeps_the_original_snapshot() -> Result<()> {
    use engine::raster::{Brush, LiveStroke};
    let src = EditSource::from(RgbaImage::new(7680, 4320));
    let mut d = initial(&src);
    let id = d.add("笔迹", LayerKind::Paint);
    let at = (2304., 2048.);
    let mut stroke = LiveStroke::new(d.dimensions(), Brush::round(512.));
    stroke.push(at);
    stroke.commit(&mut d, id, Some([255, 20, 10, 255]))?;
    for _ in 0..128 {
        d.add("空图层", LayerKind::Paint);
    }
    let mut e = Editor::fresh();
    e.stage.place(
        Bounds::new(point(px(0.), px(0.)), size(px(1962.), px(1122.))),
        1.,
        d.composition.transform(d.dimensions())?,
    );
    e.history.stack = Some(EditHistory::new(d.clone()));
    e.base = Some(d.clone());
    let hit = d.hit_test_layer(at, 4. / e.stage.scale()).unwrap();
    assert_eq!(hit, id);
    e.select_layer(hit)?;
    e.prepare_info();
    let rect = e.object_rect().unwrap();
    e.gesture = Some(Gesture::Object {
        at,
        rect,
        handle: None,
    });
    for i in 1..=1000 {
        e.drag(e.stage.project((at.0 + i as f64, at.1)), false)?;
        e.prepare_info();
        assert!(e.draft.is_none() && e.doc().unwrap().current()?.same_pixels(d.layer(id)?));
    }
    assert_eq!(e.motion.as_ref().unwrap().delta(), (1000., 0.));
    assert_eq!(e.tiles.epoch, 0);
    assert_eq!(e.history.depth(), 0);
    e.cancel_pointer();
    assert!(e.motion.is_none() && e.object_rect() == Some(rect));
    Ok(())
}

#[test]
fn proxy_removes_the_origin_and_keeps_the_upper_stack() -> Result<()> {
    let src = EditSource::from(RgbaImage::from_pixel(
        384,
        96,
        image::Rgba([20, 20, 20, 255]),
    ));
    let mut d = initial(&src);
    let bitmap = Bitmap::new(
        RgbaImage::from_pixel(32, 24, image::Rgba([240, 10, 0, 255])),
        (5, 3),
    )
    .unwrap();
    let id = d.add("目标", LayerKind::Bitmap(bitmap));
    let upper = Bitmap::new(
        RgbaImage::from_pixel(14, 14, image::Rgba([10, 180, 200, 255])),
        (246, 11),
    )
    .unwrap();
    d.add("上层", LayerKind::Bitmap(upper));
    d.select(id)?;
    let start = d.layer_bounds(id).unwrap();
    let end = start.translate(240., 0.);
    let view = Area::canvas(d.dimensions());
    let target = Target::Object;
    let p = target.prepare(d.clone(), &src)?;
    assert!(!p.dependent);
    let scene = p.render(&src, view, 1., (start, end), false, &|| true)?;
    let sample = |p: &Plane, x, y| rgba_from_texture(&p.image).unwrap()[(x, y)].0;
    assert_eq!(sample(&scene.below, 9, 9), [20, 20, 20, 255]);
    assert_eq!(
        sample(scene.active.as_ref().unwrap(), 8, 8),
        [240, 10, 0, 255]
    );
    assert_eq!(
        sample(scene.above.as_ref().unwrap(), 251, 15),
        [10, 180, 200, 255]
    );
    // 原位置不在打码区，目的地在。不能把未过滤的活动层盖在滤镜结果上。
    d.add(
        "打码",
        LayerKind::Effect(Effect {
            mask: EffectMask::Rectangle(Area::new(240., 0., 88., 90.)),
            filter: Filter::Mosaic { block_px: 32 },
        }),
    );
    d.select(id)?;
    let p = target.prepare(d.clone(), &src)?;
    assert!(p.dependent);
    let proxy = p.render(&src, view, 1., (start, end), false, &|| true)?;
    let exact = target.exact(d, start, end)?;
    assert!(proxy.active.is_none());
    assert_eq!(
        rgba_from_texture(&proxy.below.image).unwrap(),
        engine::render_document(&exact, &src)?
    );
    Ok(())
}
