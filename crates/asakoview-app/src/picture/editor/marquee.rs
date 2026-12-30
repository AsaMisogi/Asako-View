//! M 修改选区本身，V 移动内容。所有破坏性操作都读取 PixelSelection，
//! 不允许退回外接矩形；切到区域效果时只借用简单几何。
use super::*;
use engine::raster::{BLOCK, TileKey};
use std::collections::BTreeSet;
type MenuItem = (&'static str, &'static str, &'static str);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Marquee {
    Rectangle,
    Ellipse,
    Polygon,
    Brush,
}
#[derive(Default)]
pub(super) struct Polygon {
    pub points: Vec<XY>,
    end: Option<XY>,
}
fn snap(origin: XY, p: XY, shift: bool) -> XY {
    if !shift {
        return p;
    }
    let (x, y) = gestures::delta(origin, p);
    let k = std::f64::consts::FRAC_PI_4;
    let (s, c) = ((y.atan2(x) / k).round() * k).sin_cos();
    (origin.0 + x.hypot(y) * c, origin.1 + x.hypot(y) * s)
}
fn distance(a: XY, b: XY) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
impl Editor {
    pub(super) fn selection_active(&self) -> bool {
        matches!(self.tool, Tool::Marquee | Tool::Move) && self.selection.is_some()
    }
    pub(super) fn in_selection(&self, p: XY) -> bool {
        self.selection_active() && self.moving_area().is_some_and(|s| s.contains(p.0, p.1))
    }
    pub(super) fn set_selection(&mut self, value: Option<PixelSelection>) {
        self.selection_epoch = next_revision();
        self.unlock_move = false;
        let same = matches!((&self.selection,&value),(Some(PixelSelection::Mask{data:a,..}),Some(PixelSelection::Mask{data:b,..})) if Arc::ptr_eq(a,b));
        self.selection = value;
        if !same {
            self.mask_view.reset = true;
        }
    }
    pub(super) fn primitive(&self) -> Option<Selection> {
        if let Some(PixelSelection::Primitive(s)) = &self.selection {
            Some(*s)
        } else {
            None
        }
    }
    pub(super) fn locked_background(&self) -> bool {
        self.current_layer()
            .is_some_and(|l| l.locked() && matches!(l.kind(), LayerKind::Background))
    }
    pub(super) fn check_pixels(&self, unlock: bool) -> Result<()> {
        let l = self.base.as_ref().unwrap().current()?;
        ensure!(l.visible() && l.opacity() > 0., tr("图层不可见"));
        ensure!(
            !l.locked() || unlock && matches!(l.kind(), LayerKind::Background),
            if self.locked_background() {
                tr("背景已锁定，请右键选择解锁操作")
            } else {
                tr("图层已锁定")
            }
        );
        ensure!(
            matches!(
                l.kind(),
                LayerKind::Background | LayerKind::Paint | LayerKind::Bitmap(_)
            ),
            tr("请先复制为像素图层")
        );
        Ok(())
    }
    pub(super) fn polygon_hover(&mut self, pos: Point<Pixels>, shift: bool) {
        if let Some(&a) = self.polygon.points.last() {
            self.polygon.end = Some(snap(a, self.stage.inverse(pos), shift));
        }
    }
    pub(super) fn polygon_click(&mut self, p: XY, double: bool, shift: bool) -> Result<()> {
        let pts = &mut self.polygon.points;
        if pts.len() >= 3 && distance(pts[0], p) * self.stage.scale() <= 8. {
            return self.close_polygon();
        }
        let q = pts.last().map_or(p, |&a| snap(a, p, shift));
        if pts
            .last()
            .is_none_or(|&a| distance(a, q) * self.stage.scale() > 0.5)
        {
            pts.push(q);
        }
        self.polygon.end = None;
        if double {
            return self.close_polygon();
        }
        Ok(())
    }
    pub(super) fn close_polygon(&mut self) -> Result<()> {
        let pts = &self.polygon.points;
        // 不用有向面积：蝴蝶形自交路径的面积和可能为零，但仍有两片有效区域。
        let valid = pts.len() >= 3
            && pts[2..].iter().any(|&p| {
                let (a, b) = gestures::delta(pts[0], pts[1]);
                let (x, y) = gestures::delta(pts[0], p);
                (a * y - b * x).abs() > 1e-7
            });
        ensure!(valid, tr("请至少选择三个不共线的点"));
        let sel = PixelSelection::polygon(self.base.as_ref().unwrap().dimensions(), pts)?;
        ensure!(!sel.is_empty(), tr("选区为空"));
        self.polygon = Default::default();
        self.set_selection(Some(sel));
        self.notice.clear();
        Ok(())
    }
    pub(super) fn mask_begin(&mut self) -> Result<Gesture> {
        let size = self.base.as_ref().unwrap().dimensions();
        let o = &self.options;
        let before = if o.mask_op == MaskOp::Replace {
            Arc::default()
        } else {
            self.selection
                .as_ref()
                .map(|s| s.to_mask(size))
                .transpose()?
                .unwrap_or_default()
        };
        if o.mask_op == MaskOp::Replace
            || !matches!(
                self.selection,
                Some(PixelSelection::Mask { offset: (0, 0), .. })
            )
        {
            self.mask_view.reset = true;
        }
        self.unlock_move = false;
        Ok(Gesture::Mask(engine::SelectionBrush::new(
            size,
            before,
            o.mask_brush,
            o.mask_op,
        )?))
    }
    pub(super) fn paint_marquee(&self, w: &mut Window) {
        if !matches!(self.tool, Tool::Move | Tool::Marquee) {
            return;
        }
        let s = &self.stage;
        if !self.polygon.points.is_empty() {
            let pts: Vec<_> = self
                .polygon
                .points
                .iter()
                .copied()
                .chain(self.polygon.end)
                .map(|p| s.project(p))
                .collect();
            if pts.len() >= 3 {
                let mut path = gpui::PathBuilder::fill();
                path.move_to(pts[0]);
                for p in &pts[1..] {
                    path.line_to(*p);
                }
                path.close();
                if let Ok(path) = path.build() {
                    w.paint_path(path, rgba(0x298cff42));
                }
            }
            if pts.len() > 1 {
                stage::contour(w, &pts, false, true);
            }
            for (i, p) in self.polygon.points.iter().enumerate() {
                let d = if i == 0 { 10. } else { 6. };
                w.paint_quad(
                    gpui::fill(
                        Bounds::centered_at(s.project(*p), size(px(d), px(d))),
                        rgb(0xffffff),
                    )
                    .corner_radii(px(d * 0.5))
                    .border_widths(px(1.))
                    .border_color(rgb(0x122034)),
                );
            }
            return;
        }
        let Some(sel) = self.moving_area() else {
            return;
        };
        match sel {
            PixelSelection::Primitive(Selection {
                rect: r,
                elliptical,
            }) => {
                if elliptical {
                    let (x, y) = r.center();
                    let points: [_; 128] = std::array::from_fn(|i| {
                        let (sn, cs) = (std::f64::consts::TAU * i as f64 / 128.).sin_cos();
                        s.project((x + r.w * cs / 2., y + r.h * sn / 2.))
                    });
                    stage::contour(w, &points, true, true);
                } else {
                    stage::contour(w, &r.corners().map(|p| s.project(p)), true, true);
                }
            }
            PixelSelection::Mask { offset, .. } => {
                let map = |(x, y): XY| s.project((x + offset.0 as f64, y + offset.1 as f64));
                for (&(x, y), tile) in &self.mask_view.tiles {
                    transform::affine_image(
                        w,
                        &tile.image,
                        |(u, v)| {
                            map(((x as f64 + u) * BLOCK as f64, (y as f64 + v) * BLOCK as f64))
                        },
                        true,
                    );
                }
                // 等值线可能有多岛和孔洞，独立段不能首尾连成跨岛直线。
                for (width, color) in [(2.5, 0x111318), (1.2, 0xffffff)] {
                    let mut path = gpui::PathBuilder::stroke(px(width));
                    for tile in self.mask_view.tiles.values() {
                        for &[a, b] in &tile.segments {
                            let a = map(a);
                            let b = map(b);
                            if width < 2. {
                                let v = b - a;
                                let len = f32::from(v.x).hypot(f32::from(v.y));
                                let phase = (f32::from(a.x) + f32::from(a.y)).rem_euclid(10.);
                                let mut k = -phase;
                                while k < len {
                                    let end = (k + 5.).min(len);
                                    if end > 0. {
                                        path.move_to(a + v * (k.max(0.) / len));
                                        path.line_to(a + v * (end / len));
                                    }
                                    k += 10.;
                                }
                            } else {
                                path.move_to(a);
                                path.line_to(b);
                            }
                        }
                    }
                    if let Ok(path) = path.build() {
                        w.paint_path(path, rgb(color));
                    }
                }
            }
        }
    }
    pub(crate) fn selection_valid(&self, rev: u64, epoch: u64) -> bool {
        self.revision == rev
            && self.selection_epoch == epoch
            && self.selection_active()
            && self.editable()
            && !self.pending_edit()
    }
    pub(crate) fn selection_menu(&self, pos: Point<Pixels>) -> Option<(u64, Vec<MenuItem>)> {
        if !self.active()
            || !self.editable()
            || self.pending_edit()
            || self.stage.transform.is_none()
            || !self.stage.view.contains(&pos)
            || !self.in_selection(self.stage.inverse(pos))
        {
            return None;
        }
        let mut rows = vec![(tr("复制选区到新图层"), "copy", "sel_copy")];
        let locked = self.locked_background();
        if locked {
            rows.push((tr("解锁并移动"), "moveobject", "sel_move"));
        }
        rows.push(if locked {
            (tr("解锁并剪切"), "layers", "sel_unlock_cut")
        } else {
            (tr("剪切选区到新图层"), "layers", "sel_cut")
        });
        rows.push((tr("复制合并图到新图层"), "copy", "sel_merged"));
        rows.push(if locked {
            (tr("解锁并删除"), "delete", "sel_unlock_delete")
        } else {
            (tr("删除选区内容"), "delete", "sel_delete")
        });
        rows.push((tr("取消选区"), "marquee", "sel_clear"));
        Some((self.selection_epoch, rows))
    }
}

/// 只缓存非空 A8 块的半透明纹理和轮廓。拖动只平移坐标，画笔只重算变化块和一圈邻居。
struct MaskTile {
    image: Image,
    segments: Vec<[XY; 2]>,
}
#[derive(Default)]
pub(super) struct MaskView {
    tiles: HashMap<TileKey, MaskTile>,
    reset: bool,
    dirty: BTreeSet<TileKey>,
    running: Option<u64>,
}
impl MaskView {
    pub fn release(&mut self, cx: &mut App) {
        for (_, t) in self.tiles.drain() {
            cx.drop_image(t.image, None);
        }
        *self = Self::default();
    }
    pub fn dirty(&mut self, keys: &[TileKey]) {
        for &(x, y) in keys {
            for j in y.saturating_sub(1)..=y + 1 {
                for i in x.saturating_sub(1)..=x + 1 {
                    self.dirty.insert((i, j));
                }
            }
        }
    }
}
pub(super) fn schedule(id: TabId, cx: &mut App) {
    let reset = pic(cx, id).editor.mask_view.reset;
    if reset {
        let mut old = std::mem::take(&mut pic_mut(cx, id).editor.mask_view);
        old.release(cx);
    }
    let e = &mut pic_mut(cx, id).editor;
    let cache = &mut e.mask_view;
    let Some(PixelSelection::Mask { data, .. }) = &e.selection else {
        return;
    };
    if reset {
        cache.dirty.extend(data.non_empty_tiles().map(|(k, _)| k));
    }
    if cache.running.is_some() || cache.dirty.is_empty() {
        return;
    }
    let batch = std::mem::take(&mut cache.dirty);
    let data = data.clone();
    let size = e.base.as_ref().unwrap().dimensions();
    let serial = next_revision();
    cache.running = Some(serial);
    let work = cx.background_spawn(async move {
        let sel = PixelSelection::from(data.clone());
        let mut out = Vec::new();
        for key in batch {
            let tile = data.tile(key).map(|alpha| {
                let img = RgbaImage::from_fn(BLOCK, BLOCK, |x, y| {
                    image::Rgba([43, 144, 255, alpha[(y * BLOCK + x) as usize] / 3])
                });
                MaskTile {
                    image: raster::texture(img),
                    segments: sel.tile_contour_segments(size, key).unwrap_or_default(),
                }
            });
            out.push((key, tile))
        }
        out
    });
    cx.spawn(async move |cx| {
        let tiles = work.await;
        cx.update(|cx| {
            let Some(e) = state(cx)
                .sessions
                .get_mut(&id)
                .and_then(TabEntry::picture_mut)
                .map(|p| &mut p.editor)
            else {
                return;
            };
            let cache = &mut e.mask_view;
            if cache.running != Some(serial) {
                return;
            }
            cache.running = None;
            let mut drops = vec![];
            for (key, tile) in tiles {
                if let Some(old) = cache.tiles.remove(&key) {
                    drops.push(old.image)
                }
                if let Some(t) = tile {
                    cache.tiles.insert(key, t);
                }
            }
            for i in drops {
                cx.drop_image(i, None);
            }
            cx.notify(tab(cx, id).owner);
        });
    })
    .detach();
}
