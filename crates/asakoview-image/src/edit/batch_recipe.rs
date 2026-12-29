//! 配方不保存原图。点和矩形按各轴百分比重放；笔径、字号、模糊 σ 统一随短边变化。
//! 贴图与剪切移动来自特定照片，跨图重放必须同时跳过剪除和粘贴。
use super::{
    Dimensions, Op,
    doc::*,
    geometry::{Affine, Point, Rect},
    raster::{Brush, Mark, PaintLayer, PaintStroke},
    selection::Selection,
    typography::TextObject,
};
use anyhow::{Result, ensure};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    LocalBitmap,
    LocalPaste,
    LocalMove,
}
#[derive(Clone, Debug)]
pub struct Skipped {
    pub layer: LayerId,
    pub name: String,
    pub reason: SkipReason,
}
#[derive(Clone, Debug)]
pub struct BatchRecipe {
    template: EditDocument,
    pub skipped: Vec<Skipped>,
}
#[derive(Clone, Debug)]
pub struct BatchResult {
    pub document: EditDocument,
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Copy)]
struct Mapping {
    sx: f64,
    sy: f64,
    dx: f64,
    dy: f64,
    short: f32,
}
impl Mapping {
    fn point(self, (x, y): Point) -> Point {
        (x * self.sx + self.dx, y * self.sy + self.dy)
    }
    fn rect(self, r: Rect) -> Rect {
        let (x, y) = self.point((r.x, r.y));
        Rect::new(x, y, r.w * self.sx, r.h * self.sy)
    }
    fn selection(self, s: Selection) -> Selection {
        Selection {
            rect: self.rect(s.rect),
            ..s
        }
    }
    fn bitmap(self, b: &Bitmap) -> Bitmap {
        let mut b = b.clone();
        let (x, y) = self.point((b.offset.0 as f64, b.offset.1 as f64));
        b.offset = (x as i32, y as i32);
        b
    }
    fn mark(self, m: &Mark) -> Mark {
        match m {
            Mark::Paint(p) => {
                let mut p = p.clone();
                p.brush.diameter_px *= self.short;
                for a in &mut p.points {
                    *a = self.point(*a);
                }
                Mark::Paint(p)
            }
            Mark::Erase(e) => {
                let mut e = e.clone();
                e.brush.diameter_px *= self.short;
                for a in &mut e.points {
                    *a = self.point(*a);
                }
                Mark::Erase(e)
            }
            Mark::Clear(s) => Mark::Clear(self.selection(*s)),
            Mark::Fill(s, c) => Mark::Fill(self.selection(*s), *c),
            Mark::Paste(b) => Mark::Paste(self.bitmap(b)),
            Mark::Move(s, b) => Mark::Move(self.selection(*s), self.bitmap(b)),
        }
    }
    fn layer(self, l: &mut Layer, size: Dimensions) {
        match &mut l.kind {
            LayerKind::Text(t) => {
                t.position = self.point(t.position);
                t.size_px *= self.short;
                t.wrap_width = t.wrap_width.map(|w| w * self.sx);
                l.layout = Arc::default();
            }
            LayerKind::Shape(s) => {
                s.start = self.point(s.start);
                s.end = self.point(s.end);
                s.width_px *= self.short;
                s.inset_px *= self.short;
            }
            LayerKind::Effect(e) => {
                match &mut e.filter {
                    Filter::Mosaic { block_px } => {
                        *block_px = ((*block_px as f32 * self.short).round() as u32).max(1)
                    }
                    Filter::Gaussian { sigma_px } => *sigma_px *= self.short,
                }
                match &mut e.mask {
                    EffectMask::Rectangle(r) | EffectMask::Ellipse(r) => *r = self.rect(*r),
                    EffectMask::Brush(m) => *m = Arc::new(m.scaled(self.sx, self.sy, size)),
                }
            }
            _ => {}
        }
    }
}

impl Layer {
    /// 对象层没有可移动的 RGBA 位图。变框或平移时重放的是稀疏擦痕，不是把对象
    /// 拍平成像素。与批量配方共用坐标映射：两轴独立，圆形笔径随较小的缩放比变化。
    /// 即使移出了画布也保留原始轨迹；只改颜色、文字内容或滤镜参数则无需重建。
    pub(super) fn follow_object(&mut self, new: &LayerKind, size: Dimensions) {
        if self.raster.marks().len() == 0 {
            return;
        }
        let frame = |kind: &LayerKind| match kind {
            LayerKind::Shape(s) => Some(s.frame()),
            LayerKind::Effect(e) => e.mask.bounds(),
            LayerKind::Text(t) => Some(Rect::new(
                t.position.0,
                t.position.1,
                t.size_px as f64,
                t.size_px as f64,
            )),
            _ => None,
        };
        let (Some(a), Some(b)) = (frame(&self.kind), frame(new)) else {
            return;
        };
        if a == b || !a.valid() || !b.valid() {
            return;
        }
        let (sx, sy) = (b.w / a.w, b.h / a.h);
        let map = Mapping {
            sx,
            sy,
            dx: b.x - a.x * sx,
            dy: b.y - a.y * sy,
            short: sx.min(sy) as f32,
        };
        let mut next = PaintLayer::default();
        for m in self.raster.marks() {
            next.relocate(map.mark(m), size);
        }
        self.raster = Arc::new(next);
    }
}

impl EditDocument {
    /// 移动画笔层仍保留可重放的矢量笔迹，不把整幅画布浮选成贴图。
    pub fn move_paint(&mut self, id: LayerId, delta: Point) -> Result<()> {
        let size = self.size;
        let layer = self.get_mut(id)?;
        layer.editable_pixels()?;
        ensure!(matches!(layer.kind, LayerKind::Paint), "请选择绘制层");
        let map = Mapping {
            sx: 1.,
            sy: 1.,
            short: 1.,
            dx: delta.0,
            dy: delta.1,
        };
        let mut edits = PaintLayer::default();
        for mark in layer.raster.marks() {
            edits.relocate_paint(map.mark(mark), size);
        }
        layer.raster = Arc::new(edits);
        Ok(())
    }

    /// 切到别的照片编辑后再回来：从本图的旧快照恢复仅属于本图的贴图及移动。
    /// 调用者已核对路径和版本。保持原有 ID 和顺序，配方中已删除的绘制层不复活。
    pub fn restore_local_edits(&mut self, previous: &Self) -> Result<()> {
        ensure!(self.size == previous.size, "原图尺寸已变化");
        let layers = Arc::make_mut(&mut self.layers);
        for (i, old) in previous.layers.iter().enumerate() {
            if matches!(old.kind, LayerKind::Bitmap(_)) {
                if !layers.iter().any(|l| l.id == old.id) {
                    let pos = previous.layers[i + 1..]
                        .iter()
                        .find_map(|above| layers.iter().position(|l| l.id == above.id))
                        .unwrap_or(i.min(layers.len()));
                    layers.insert(pos, old.clone());
                    self.next = self.next.max(old.id.0 + 1);
                }
                continue;
            }
            let Some(layer) = layers.iter_mut().find(|l| l.id == old.id) else {
                continue;
            };
            let mut marks = None;
            for (i, m) in old.raster.marks().enumerate() {
                if matches!(m, Mark::Move(..) | Mark::Paste(_)) {
                    let list = marks
                        .get_or_insert_with(|| layer.raster.marks().cloned().collect::<Vec<_>>());
                    list.insert(i.min(list.len()), m.clone());
                }
            }
            if let Some(list) = marks {
                let mut edits = PaintLayer::default();
                for mark in list {
                    edits.append(mark, self.size, !matches!(layer.kind, LayerKind::Paint));
                }
                layer.raster = Arc::new(edits);
            }
        }
        Ok(())
    }
    pub fn move_bitmap(&mut self, id: LayerId, offset: (i32, i32)) -> Result<()> {
        let size = self.size;
        let l = self.get_mut(id)?;
        l.editable_pixels()?;
        let LayerKind::Bitmap(b) = &mut l.kind else {
            anyhow::bail!("请选择贴图层")
        };
        let map = Mapping {
            sx: 1.,
            sy: 1.,
            dx: offset.0 as f64 - b.offset.0 as f64,
            dy: offset.1 as f64 - b.offset.1 as f64,
            short: 1.,
        };
        b.offset = offset;
        let mut edits = PaintLayer::default();
        for m in l.raster.marks() {
            edits.relocate(map.mark(m), size);
        }
        l.raster = Arc::new(edits);
        Ok(())
    }
    pub fn to_batch_recipe(&self) -> BatchRecipe {
        let mut skipped = vec![];
        for l in self.layers() {
            let mut skip = |reason| {
                skipped.push(Skipped {
                    layer: l.id,
                    name: l.name.clone(),
                    reason,
                })
            };
            if matches!(l.kind, LayerKind::Bitmap(_)) {
                skip(SkipReason::LocalBitmap);
                continue;
            }
            for mark in l.raster.marks() {
                match mark {
                    Mark::Move(..) => skip(SkipReason::LocalMove),
                    Mark::Paste(_) => skip(SkipReason::LocalPaste),
                    _ => {}
                }
            }
        }
        BatchRecipe {
            template: self.clone(),
            skipped,
        }
    }
    pub fn apply_to_target(
        &self,
        target_source: &EditSource,
        target_dims: Dimensions,
    ) -> Result<BatchResult> {
        self.to_batch_recipe()
            .apply_to_target(target_source, target_dims)
    }
}
impl BatchRecipe {
    pub fn apply_to_target(&self, source: &EditSource, size: Dimensions) -> Result<BatchResult> {
        ensure!(
            source.dimensions() == size && size.0 > 0 && size.1 > 0,
            "批量目标尺寸不符"
        );
        let mut doc = self.template.clone();
        let old = doc.size;
        let map = Mapping {
            sx: size.0 as f64 / old.0 as f64,
            sy: size.1 as f64 / old.1 as f64,
            dx: 0.,
            dy: 0.,
            short: size.0.min(size.1) as f32 / old.0.min(old.1) as f32,
        };
        if let Some(crop) = doc.composition.crop {
            let (_, from) = doc.composition.expanded(old)?;
            let (_, to) = doc.composition.expanded(size)?;
            let projected = Mapping {
                sx: to.0 as f64 / from.0 as f64,
                sy: to.1 as f64 / from.1 as f64,
                ..map
            }
            .rect(crop);
            doc.composition.crop = Some(if let Some(r) = doc.composition.aspect.ratio() {
                projected.fit(r)
            } else {
                projected
            });
        }
        doc.composition.transform(size)?;
        doc.size = size;
        let layers = Arc::make_mut(&mut doc.layers);
        layers.retain(|l| !matches!(l.kind, LayerKind::Bitmap(_)));
        if !layers.iter().any(|l| Some(l.id) == doc.selected) {
            doc.selected = layers.last().map(Layer::id);
        }
        for l in layers {
            map.layer(l, size);
            // 等尺寸重放可直接复用稀疏块，尤其避免跨多层的一笔在未命中的空块上
            // 再分配擦除平面。涉及本地粘贴/剪移时仍按原约定单独剔除。
            if old == size
                && !l
                    .raster
                    .marks()
                    .any(|m| matches!(m, Mark::Move(..) | Mark::Paste(_)))
            {
                continue;
            }
            let mut edits = PaintLayer::default();
            for m in l.raster.marks() {
                if !matches!(m, Mark::Move(..) | Mark::Paste(_)) {
                    // 对象和擦痕使用同一坐标系。保留被裁到画布外的轨迹，以便稍后移回。
                    if matches!(
                        l.kind,
                        LayerKind::Shape(_) | LayerKind::Text(_) | LayerKind::Effect(_)
                    ) {
                        edits.relocate(map.mark(m), size);
                    } else {
                        edits.append(map.mark(m), size, !matches!(l.kind, LayerKind::Paint));
                    }
                }
            }
            l.raster = Arc::new(edits);
        }
        Ok(BatchResult {
            document: doc,
            skipped: self.skipped.clone(),
        })
    }
}

/// 旧 Op 以“上一步输出”为坐标。升级时逐步反投影到原图，转向/裁剪只改构图，
/// 文字、形状和效果保持可编辑。需要旧渲染器逐像素复刻时仍直接用 edit::render。
impl EditDocument {
    pub fn from_ops(source: &EditSource, ops: &[Op]) -> Result<Self> {
        let mut doc = Self::new(source);
        for op in ops {
            let t = doc.composition.transform(doc.size)?;
            let (w, h) = t.output_size;
            let pos =
                |(x, y): super::Pos| t.inverse.map((x as f64 * w as f64, y as f64 * h as f64));
            let px = |f: f32| (f.clamp(0., 1.) * w.min(h) as f32).max(1.);
            let color = |rgb: u32| {
                let [_, r, g, b] = rgb.to_be_bytes();
                [r, g, b, 255]
            };
            let area = |r| {
                let a = super::area((w, h), r);
                Rect::new(a.x as f64, a.y as f64, a.width as f64, a.height as f64)
            };
            match op {
                Op::Crop(r) => doc.composition.crop = Some(area(*r).translate(t.crop.x, t.crop.y)),
                Op::Clockwise | Op::CounterClockwise | Op::FlipHorizontal | Op::FlipVertical => {
                    let c = &mut doc.composition;
                    match op {
                        Op::Clockwise => c.rotation_deg += 90.,
                        Op::CounterClockwise => c.rotation_deg -= 90.,
                        Op::FlipHorizontal => {
                            c.rotation_deg = -c.rotation_deg;
                            c.flip_horizontal ^= true;
                        }
                        _ => {
                            c.rotation_deg = -c.rotation_deg;
                            c.flip_vertical ^= true;
                        }
                    }
                    if let Some(crop) = c.crop {
                        let (new, _) = c.expanded(doc.size)?;
                        c.crop = Some(new.bounds(t.expanded.inverse().bounds(crop)));
                    }
                }
                Op::Mosaic(r, f) | Op::Gaussian(r, f) => {
                    let filter = if matches!(op, Op::Mosaic(..)) {
                        Filter::Mosaic {
                            block_px: px(*f).round().max(2.) as u32,
                        }
                    } else {
                        Filter::Gaussian { sigma_px: px(*f) }
                    };
                    doc.add(
                        "效果",
                        LayerKind::Effect(Effect {
                            filter,
                            mask: EffectMask::Rectangle(t.inverse.bounds(area(*r))),
                        }),
                    );
                }
                Op::Stroke(points, rgb, f) => {
                    let id = doc.add("画笔", LayerKind::Paint);
                    doc.mark(
                        id,
                        Mark::Paint(PaintStroke {
                            points: points.iter().copied().map(pos).collect(),
                            color: color(*rgb),
                            brush: Brush::round(px(*f)),
                        }),
                    )?;
                }
                Op::Arrow(r, rgb, f) | Op::Rectangle(r, rgb, f) | Op::Ellipse(r, rgb, f) => {
                    let kind = match op {
                        Op::Arrow(..) => ShapeKind::Arrow,
                        Op::Ellipse(..) => ShapeKind::Ellipse,
                        _ => ShapeKind::Rectangle,
                    };
                    doc.add(
                        "形状",
                        LayerKind::Shape(Shape::new(
                            kind,
                            pos(r[0]),
                            pos(r[1]),
                            color(*rgb),
                            px(*f),
                        )),
                    );
                }
                Op::Border(rgb, f) => {
                    doc.add(
                        "边框",
                        LayerKind::Shape(Shape::new(
                            ShapeKind::InnerBorder,
                            pos((0., 0.)),
                            pos((1., 1.)),
                            color(*rgb),
                            px(*f).round(),
                        )),
                    );
                }
                Op::Text(p, text, rgb, f) => {
                    let Affine([[a, b, _], [c, d, _]]) = t.inverse;
                    doc.add(
                        "文字",
                        LayerKind::Text(TextObject {
                            position: pos(*p),
                            text: text.clone(),
                            color: color(*rgb),
                            size_px: px(*f),
                            rotation_deg: c.atan2(a).to_degrees(),
                            flip_vertical: a * d - b * c < 0.,
                            ..Default::default()
                        }),
                    );
                }
            }
        }
        Ok(doc)
    }
}
