//! 画笔、橡皮和选区共用一个稀疏平面。直通 RGBA 只在混合时临时预乘。
//! 不为透明层预分配画布；历史版本、复制层仅共享未变的 Arc 图块。
use super::{
    Dimensions,
    doc::{Bitmap, EditDocument, LayerId},
    geometry::{Point, Rect},
    selection::Selection,
};
use image::{Rgba, RgbaImage};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

mod live;
pub use live::{EraseTarget, LiveEffectStroke, LiveErase};

pub const BLOCK: u32 = 256;
pub type TileKey = (u32, u32);
const LEN: usize = (BLOCK * BLOCK) as usize;

#[derive(Clone, Copy, Debug)]
pub struct Brush {
    pub diameter_px: f32,
    /// 硬芯占半径比例，0..=1；外围线性羽化。
    pub hardness: f32,
    pub opacity: f32,
}
impl Brush {
    pub fn round(diameter_px: f32) -> Self {
        Self {
            diameter_px,
            hardness: 1.,
            opacity: 1.,
        }
    }
}
#[derive(Clone, Debug)]
pub struct PaintStroke {
    pub points: Vec<Point>,
    pub brush: Brush,
    pub color: [u8; 4],
}
#[derive(Clone, Debug)]
pub struct EraseStroke {
    pub points: Vec<Point>,
    pub brush: Brush,
}
#[derive(Clone, Debug)]
pub enum Mark {
    Paint(PaintStroke),
    Erase(EraseStroke),
    Clear(Selection),
    Fill(Selection, [u8; 4]),
    Paste(Bitmap),
    Move(Selection, Bitmap),
}

#[inline]
pub(crate) fn mul(a: u8, b: u8) -> u8 {
    ((a as u32 * b as u32 + 127) / 255) as u8
}
pub(crate) fn alpha(opacity: f32) -> u8 {
    (opacity.clamp(0., 1.) * 255.).round() as u8
}
/// 直通色下的 destination-out：把 RGB 也乘一次覆盖率，会在透明边缘留下暗线。
#[inline]
pub fn destination_out(dst: &mut Rgba<u8>, coverage: u8) {
    dst[3] = mul(dst[3], 255 - coverage);
}
/// 合并预乘量后只做一次反预乘。keep 是底层仍能透过的比例。
#[inline]
pub(crate) fn combine(dst: &mut Rgba<u8>, src: Rgba<u8>, keep: u8) {
    if src[3] == 0 {
        dst[3] = mul(dst[3], keep);
        return;
    }
    if keep == 0 || dst[3] == 0 {
        *dst = src;
        return;
    }
    let a = src[3] as u32 * 255;
    let b = dst[3] as u32 * keep as u32;
    for i in 0..3 {
        dst[i] = ((src[i] as u32 * a + dst[i] as u32 * b + (a + b) / 2) / (a + b)) as u8;
    }
    dst[3] = ((a + b + 127) / 255).min(255) as u8;
}
#[inline]
pub(crate) fn over(dst: &mut Rgba<u8>, mut src: Rgba<u8>, opacity: u8) {
    src[3] = mul(src[3], opacity);
    combine(dst, src, 255 - src[3]);
}

pub(crate) fn block_rect((x, y): TileKey) -> Rect {
    Rect::new(
        (x * BLOCK) as f64,
        (y * BLOCK) as f64,
        BLOCK as f64,
        BLOCK as f64,
    )
}
pub(crate) fn blocks(bounds: Rect) -> impl Iterator<Item = TileKey> {
    let (x0, y0) = (bounds.x as u32 / BLOCK, bounds.y as u32 / BLOCK);
    let (x1, y1) = (
        (bounds.right().ceil() as u32).div_ceil(BLOCK),
        (bounds.bottom().ceil() as u32).div_ceil(BLOCK),
    );
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| (x, y)))
}
pub(crate) fn segment_distance((x, y): Point, (u, v): Point, (a, b): Point) -> f64 {
    let (dx, dy) = (a - u, b - v);
    let t =
        (((x - u) * dx + (y - v) * dy) / (dx * dx + dy * dy).max(f64::MIN_POSITIVE)).clamp(0., 1.);
    let (x, y) = (x - u - t * dx, y - v - t * dy);
    (x * x + y * y).sqrt()
}
pub(crate) fn path_hit(points: &[Point], p: Point, r: f64) -> bool {
    points
        .iter()
        .enumerate()
        .any(|(i, &b)| segment_distance(p, points[i.saturating_sub(1)], b) <= r)
}

type A8 = Arc<Vec<u8>>;
/// 0 表示不生效，255 表示完全覆盖。既能作实时手势的最大覆盖率，也能作效果层蒙版。
#[derive(Clone, Debug, Default)]
pub struct SparseMask {
    tiles: HashMap<TileKey, A8>,
    // 只做 max 写入，包围盒只增不减。合成每个视口块时均需查询，不能反复扫描 A8。
    bounds: Option<Rect>,
}

/// 一行内本次真正增大的连续覆盖区间。x1 是开端点；区间永不跨越图块。
#[derive(Clone, Copy)]
struct Span {
    key: TileKey,
    y: u32,
    x0: u32,
    x1: u32,
}
impl Span {
    fn rect(self) -> Rect {
        Rect::new(
            self.x0 as f64,
            self.y as f64,
            (self.x1 - self.x0) as f64,
            1.,
        )
    }
}
impl SparseMask {
    pub fn bytes(&self) -> usize {
        self.tiles.len() * LEN
    }
    pub fn coverage(&self, x: u32, y: u32) -> u8 {
        self.tiles
            .get(&(x / BLOCK, y / BLOCK))
            .map_or(0, |a| a[((y % BLOCK) * BLOCK + x % BLOCK) as usize])
    }
    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }
    /// 只处理分配过的块。放大时按目标像素中心分配区间，不留缝；
    /// 缩小时把源像素中心投到目标桶并取最大覆盖率，避免细小的打码点恰好被跳过。
    pub(crate) fn scaled(&self, sx: f64, sy: f64, size: Dimensions) -> Self {
        self.remap(sx, sy, (0., 0.), size)
    }
    pub(crate) fn remap(&self, sx: f64, sy: f64, (dx, dy): Point, size: Dimensions) -> Self {
        if (sx, sy, dx, dy) == (1., 1., 0., 0.) {
            return self.clone();
        }
        let axis = |p: u32, scale: f64, offset: f64, limit: u32| {
            let start = p as f64 * scale + offset;
            let (a, b) = if scale < 1. {
                let i = (start + scale * 0.5).floor();
                (i, i + 1.)
            } else {
                ((start - 0.5).ceil(), (start + scale - 0.5).ceil())
            };
            (a as u32).min(limit)..(b as u32).min(limit)
        };
        let mut out = Self::default();
        for (&key, tile) in &self.tiles {
            let Some(r) = self.bounds.and_then(|b| b.intersect(block_rect(key))) else {
                continue;
            };
            for v in r.y as u32..r.bottom() as u32 {
                let ys = axis(v, sy, dy, size.1);
                if ys.is_empty() {
                    continue;
                }
                for u in r.x as u32..r.right() as u32 {
                    let a = tile[((v % BLOCK) * BLOCK + u % BLOCK) as usize];
                    if a == 0 {
                        continue;
                    }
                    let xs = axis(u, sx, dx, size.0);
                    for y in ys.clone() {
                        for x in xs.clone() {
                            out.max_at(x, y, a);
                        }
                    }
                }
            }
        }
        out
    }
    fn max_at(&mut self, x: u32, y: u32, value: u8) -> bool {
        let tile = self
            .tiles
            .entry((x / BLOCK, y / BLOCK))
            .or_insert_with(|| Arc::new(vec![0; LEN]));
        let i = ((y % BLOCK) * BLOCK + x % BLOCK) as usize;
        if tile[i] >= value {
            return false;
        }
        Arc::make_mut(tile)[i] = value;
        let p = Rect::new(x as f64, y as f64, 1., 1.);
        self.bounds = Some(self.bounds.map_or(p, |b| b.union(p)));
        true
    }
    /// 每次移动只扫新增的胶囊。按行裁掉长斜线的空白三角形，开销随路径长度而非外框面积增长。
    pub fn sweep(&mut self, size: Dimensions, a: Point, b: Point, brush: Brush) -> Vec<TileKey> {
        self.sweep_clipped(size, a, b, brush, None, |_| {})
    }
    fn sweep_clipped(
        &mut self,
        size: Dimensions,
        a: Point,
        b: Point,
        brush: Brush,
        only: Option<&HashSet<TileKey>>,
        mut visit: impl FnMut(Span),
    ) -> Vec<TileKey> {
        let radius = brush.diameter_px as f64 / 2.;
        let mut dirty = HashSet::new();
        if radius <= 0. || !radius.is_finite() || brush.opacity <= 0. {
            return Vec::new();
        }
        let edge = radius + 0.5;
        let feather = radius * (1. - brush.hardness.clamp(0., 1.) as f64);
        let (a, b) = if a.1 <= b.1 { (a, b) } else { (b, a) };
        let x_at = |y: f64| a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1)).clamp(0., 1.);
        for y in ((a.1 - edge) as u32)..((b.1 + edge).ceil() as u32).min(size.1) {
            let cy = y as f64 + 0.5;
            let (x0, x1) = if b.1 == a.1 {
                (a.0, b.0)
            } else {
                (x_at(cy - edge), x_at(cy + edge))
            };
            let start = (x0.min(x1) - edge) as u32;
            let end = ((x0.max(x1) + edge).ceil() as u32).min(size.0);
            // 以行与块的交段为单位跳过未失效区域；不在脏块外创建临时 A8 缓冲。
            for col in start / BLOCK..end.div_ceil(BLOCK) {
                let key = (col, y / BLOCK);
                if only.is_some_and(|set| !set.contains(&key)) {
                    continue;
                }
                let mut first = None;
                let stop = end.min((col + 1).saturating_mul(BLOCK));
                for x in start.max(col * BLOCK)..stop {
                    let d = segment_distance((x as f64 + 0.5, cy), a, b);
                    // 以半个像素为抗锯齿外沿，硬度降低时只向内拓宽过渡区。
                    let v = ((edge - d) / (0.5 + feather).max(1.))
                        .clamp(0., 1.)
                        .min(2. * radius);
                    let coverage = alpha(v as f32 * brush.opacity.clamp(0., 1.));
                    if coverage > 0 && self.max_at(x, y, coverage) {
                        first.get_or_insert(x);
                    } else if let Some(x0) = first.take() {
                        dirty.insert(key);
                        visit(Span { key, y, x0, x1: x });
                    }
                }
                if let Some(x0) = first {
                    dirty.insert(key);
                    visit(Span {
                        key,
                        y,
                        x0,
                        x1: stop,
                    });
                }
            }
        }
        let mut keys: Vec<_> = dirty.into_iter().collect();
        keys.sort_unstable();
        keys
    }
}

/// 一笔内往返只取最大值。界面可在按下及移动时调用 push，松手时一次提交。
pub struct LiveStroke {
    pub mask: SparseMask,
    points: Vec<Point>,
    brush: Brush,
    size: Dimensions,
}
impl LiveStroke {
    pub fn new(size: Dimensions, brush: Brush) -> Self {
        Self {
            size,
            brush,
            mask: SparseMask::default(),
            points: vec![],
        }
    }
    pub fn push(&mut self, p: Point) -> Vec<TileKey> {
        self.push_spans(p, |_| {})
    }
    fn push_spans(&mut self, p: Point, visit: impl FnMut(Span)) -> Vec<TileKey> {
        let a = self.points.last().copied().unwrap_or(p);
        self.points.push(p);
        self.mask
            .sweep_clipped(self.size, a, p, self.brush, None, visit)
    }
    /// draft 从按下时的 original 克隆一次，后续只刷新 push 返回的块。
    /// 对每个脏块先恢复手势前版本再盖最大覆盖率，不叠加前一帧的流量。
    pub fn update_preview(
        &self,
        original: &EditDocument,
        draft: &mut EditDocument,
        id: LayerId,
        color: Option<[u8; 4]>,
        dirty: &[TileKey],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.size == original.dimensions() && self.size == draft.dimensions(),
            "笔迹与文档尺寸不符"
        );
        let layer = original.layer(id)?;
        layer.check_stroke(color.is_none())?;
        let base = !matches!(layer.kind(), super::doc::LayerKind::Paint);
        let dst = Arc::make_mut(&mut draft.get_mut(id)?.raster);
        for &key in dirty {
            if let Some(tile) = layer.raster().tiles.get(&key) {
                dst.tiles.insert(key, tile.clone());
            } else {
                dst.tiles.remove(&key);
            }
            if let Some(coverage) = self.mask.tiles.get(&key) {
                dst.stamp(key, coverage, color, base);
            }
        }
        Ok(())
    }
    /// 松手直接提交已算好的稀疏蒙版，不再从头扫一遍长路径。None 为橡皮。
    pub fn commit(
        mut self,
        doc: &mut EditDocument,
        id: LayerId,
        color: Option<[u8; 4]>,
    ) -> anyhow::Result<Vec<TileKey>> {
        anyhow::ensure!(self.size == doc.dimensions(), "笔迹与文档尺寸不符");
        let layer = doc.get_mut(id)?;
        layer.check_stroke(color.is_none())?;
        let base = !matches!(layer.kind(), super::doc::LayerKind::Paint);
        let raster = Arc::make_mut(&mut layer.raster);
        let mut keys = vec![];
        for (key, coverage) in self.mask.tiles.drain() {
            if raster.stamp(key, &coverage, color, base) {
                keys.push(key);
            }
        }
        keys.sort_unstable();
        if !keys.is_empty() {
            raster.record(self.finish(color), &keys);
        }
        Ok(keys)
    }
    pub fn finish(self, color: Option<[u8; 4]>) -> Mark {
        match color {
            Some(color) => Mark::Paint(PaintStroke {
                points: self.points,
                brush: self.brush,
                color,
            }),
            None => Mark::Erase(EraseStroke {
                points: self.points,
                brush: self.brush,
            }),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Patch {
    /// 纯橡皮只分配 removed；透明画层只需 ink。底图混合形式为 ink + base × (1-removed)。
    ink: Option<Arc<RgbaImage>>,
    removed: Option<A8>,
    /// 同块内也只混合笔迹触及的行列，末端为开区间。
    extent: Option<[u32; 4]>,
}
impl Patch {
    /// 擦除平面存“已去掉多少”，未分配即完整保留。参数是块内坐标。
    #[inline]
    pub(crate) fn keep(&self, x: u32, y: u32) -> u8 {
        self.removed
            .as_ref()
            .map_or(255, |a| 255 - a[(y * BLOCK + x) as usize])
    }
    pub(crate) fn bounds(&self, key: TileKey) -> Option<Rect> {
        let [x, y, x1, y1] = self.extent?;
        Some(Rect::new(
            (key.0 * BLOCK + x) as f64,
            (key.1 * BLOCK + y) as f64,
            (x1 - x) as f64,
            (y1 - y) as f64,
        ))
    }
    fn apply(&mut self, i: usize, color: Option<[u8; 4]>, coverage: u8, base: bool) {
        let amount = color.map_or(coverage, |c| mul(c[3], coverage));
        if amount == 0 {
            return;
        }
        let (x, y) = (i as u32 % BLOCK, i as u32 / BLOCK);
        let r = self.extent.get_or_insert([x, y, x + 1, y + 1]);
        r[0] = r[0].min(x);
        r[1] = r[1].min(y);
        r[2] = r[2].max(x + 1);
        r[3] = r[3].max(y + 1);
        if let Some(c) = color {
            let tile = self
                .ink
                .get_or_insert_with(|| Arc::new(RgbaImage::new(BLOCK, BLOCK)));
            over(&mut Arc::make_mut(tile)[(x, y)], Rgba(c), coverage);
        } else if let Some(tile) = &mut self.ink {
            destination_out(&mut Arc::make_mut(tile)[(x, y)], coverage);
        }
        if base {
            let tile = Arc::make_mut(self.removed.get_or_insert_with(|| Arc::new(vec![0; LEN])));
            tile[i] = 255 - mul(255 - tile[i], 255 - amount);
        }
    }
    pub(crate) fn pixel(&self, x: u32, y: u32, dst: &mut Rgba<u8>) {
        let ink = self
            .ink
            .as_ref()
            .map_or(Rgba([0; 4]), |image| image[(x, y)]);
        if let Some(mask) = &self.removed {
            combine(dst, ink, 255 - mask[(y * BLOCK + x) as usize]);
        } else {
            *dst = ink;
        }
    }
}
#[derive(Clone, Debug)]
struct Record {
    mark: Mark,
    keys: Vec<TileKey>,
}
#[derive(Clone, Debug, Default)]
pub struct PaintLayer {
    records: Vec<Arc<Record>>,
    tiles: HashMap<TileKey, Patch>,
}
impl PaintLayer {
    pub(crate) fn keep(&self, x: u32, y: u32) -> u8 {
        self.patch((x / BLOCK, y / BLOCK))
            .map_or(255, |p| p.keep(x % BLOCK, y % BLOCK))
    }

    /// 命中、擦除都看本层最终 alpha，包含贴图上的补画、选区移动和旧擦痕。
    pub(crate) fn pixel_alpha(&self, x: u32, y: u32, mut base: Rgba<u8>) -> u8 {
        if let Some(patch) = self.patch((x / BLOCK, y / BLOCK)) {
            patch.pixel(x % BLOCK, y % BLOCK, &mut base);
        }
        base[3]
    }

    /// extent 是历史笔迹上界，擦掉最外一笔后可能变小；只在查询时扫描各稀疏块的
    /// 有墨范围，不把已经全透明的旧块纳入手柄框。
    pub(crate) fn ink_bounds(&self) -> Option<Rect> {
        let mut result: Option<Rect> = None;
        for (&key, patch) in &self.tiles {
            let (Some(ink), Some([x0, y0, x1, y1])) = (&patch.ink, patch.extent) else {
                continue;
            };
            for y in y0..y1 {
                let mut row = (x0..x1).filter(|&x| ink[(x, y)][3] != 0);
                if let Some(first) = row.next() {
                    let last = row.next_back().unwrap_or(first);
                    let r = Rect::new(
                        (key.0 * BLOCK + first) as f64,
                        (key.1 * BLOCK + y) as f64,
                        (last - first + 1) as f64,
                        1.,
                    );
                    result = Some(result.map_or(r, |b| b.union(r)));
                }
            }
        }
        result
    }

    pub(crate) fn ink_hit(&self, (x, y): Point, tolerance: f64) -> bool {
        if self.pixel_alpha(x as u32, y as u32, Rgba([0; 4])) != 0 {
            return true;
        }
        if tolerance == 0. {
            return false;
        }
        let area = Rect::new(x - tolerance, y - tolerance, tolerance * 2., tolerance * 2.);
        self.tiles.iter().any(|(&key, p)| {
            let Some(r) = p.bounds(key).and_then(|r| r.intersect(area)) else {
                return false;
            };
            let Some(ink) = &p.ink else { return false };
            (r.y as u32..r.bottom().ceil() as u32).any(|v| {
                (r.x as u32..r.right().ceil() as u32).any(|u| {
                    ink[(u % BLOCK, v % BLOCK)][3] != 0
                        && (u as f64 + 0.5 - x).hypot(v as f64 + 0.5 - y) <= tolerance
                })
            })
        })
    }
    pub fn marks(&self) -> impl DoubleEndedIterator<Item = &Mark> + ExactSizeIterator {
        self.records.iter().map(|r| &r.mark)
    }
    pub fn bytes(&self) -> usize {
        self.tiles
            .values()
            .map(|p| LEN * (4 * usize::from(p.ink.is_some()) + usize::from(p.removed.is_some())))
            .sum()
    }
    /// 只暴露稀疏键，图层面板切换显隐/排序无需扫描画布。
    pub fn tile_keys(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.tiles.keys().copied()
    }
    /// 历史回退与前进时只比较稀疏图块的 Arc 身份。墨水和底图擦除掩码各自 COW，
    /// 任一端增删、任一缓冲被替换都要重画；无需遍历 256×256 的像素。
    pub fn changed_tiles(&self, previous: &Self) -> Vec<TileKey> {
        fn shared<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.tiles
            .iter()
            .filter_map(|(&k, v)| {
                let same = previous.tiles.get(&k).is_some_and(|old| {
                    shared(&v.ink, &old.ink) && shared(&v.removed, &old.removed)
                });
                (!same).then_some(k)
            })
            .chain(
                previous
                    .tiles
                    .keys()
                    .filter(|k| !self.tiles.contains_key(k))
                    .copied(),
            )
            .collect()
    }
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }
    pub(crate) fn patch(&self, key: TileKey) -> Option<&Patch> {
        self.tiles.get(&key)
    }
    fn stamp(&mut self, key: TileKey, coverage: &[u8], color: Option<[u8; 4]>, base: bool) -> bool {
        if color.is_some_and(|c| c[3] == 0)
            || (!base && color.is_none() && !self.tiles.contains_key(&key))
        {
            return false;
        }
        let patch = self.tiles.entry(key).or_default();
        for (i, &v) in coverage.iter().enumerate() {
            if v > 0 {
                patch.apply(i, color, v, base);
            }
        }
        true
    }
    fn record(&mut self, mark: Mark, keys: &[TileKey]) {
        self.records.push(Arc::new(Record {
            mark,
            keys: keys.to_vec(),
        }));
    }
    /// 贴图移到画布外仍保留轨迹，返回时能从原始命令重建擦痕。
    pub(crate) fn relocate_paint(&mut self, mark: Mark, size: Dimensions) {
        let keys = self.apply(&mark, size, false, None);
        self.record(mark, &keys);
    }
    pub(crate) fn relocate(&mut self, mark: Mark, size: Dimensions) {
        let keys = self.apply(&mark, size, true, None);
        self.record(mark, &keys);
    }
    pub(crate) fn append(&mut self, mark: Mark, size: Dimensions, base: bool) -> Vec<TileKey> {
        let keys = self.apply(&mark, size, base, None);
        if !keys.is_empty() {
            self.record(mark, &keys);
        }
        keys
    }
    fn apply(
        &mut self,
        mark: &Mark,
        size: Dimensions,
        base: bool,
        only: Option<&HashSet<TileKey>>,
    ) -> Vec<TileKey> {
        let mut keys = vec![];
        match mark {
            Mark::Move(area, bitmap) => {
                let mut touched = self.apply(&Mark::Clear(*area), size, base, only);
                touched.extend(self.apply(&Mark::Paste(bitmap.clone()), size, base, only));
                touched.sort_unstable();
                touched.dedup();
                return touched;
            }
            Mark::Paint(PaintStroke { points, brush, .. })
            | Mark::Erase(EraseStroke { points, brush }) => {
                let mut mask = SparseMask::default();
                for (i, &p) in points.iter().enumerate() {
                    let a = points[i.saturating_sub(1)];
                    mask.sweep_clipped(size, a, p, *brush, only, |_| {});
                }
                let color = if let Mark::Paint(p) = mark {
                    Some(p.color)
                } else {
                    None
                };
                for (key, coverage) in mask.tiles {
                    if self.stamp(key, &coverage, color, base) {
                        keys.push(key);
                    }
                }
                keys.sort_unstable();
            }
            _ => {
                let bounds = match mark {
                    Mark::Clear(s) | Mark::Fill(s, _) => s.rect,
                    Mark::Paste(b) => b.bounds(),
                    _ => unreachable!(),
                };
                let Some(area) = bounds.intersect(Rect::canvas(size)) else {
                    return keys;
                };
                for key in blocks(area) {
                    if only.is_some_and(|k| !k.contains(&key)) {
                        continue;
                    }
                    let Some(r) = area.intersect(block_rect(key)) else {
                        continue;
                    };
                    let mut patch = self.tiles.remove(&key).unwrap_or_default();
                    for y in r.y as u32..r.bottom().ceil() as u32 {
                        for x in r.x as u32..r.right().ceil() as u32 {
                            let (c, a) = match mark {
                                Mark::Clear(s) => (None, s.coverage(x, y)),
                                Mark::Fill(s, c) => (Some(*c), s.coverage(x, y)),
                                Mark::Paste(b) => (Some(b.pixel(x, y).0), 255),
                                _ => unreachable!(),
                            };
                            patch.apply(((y % BLOCK) * BLOCK + x % BLOCK) as usize, c, a, base);
                        }
                    }
                    if patch.ink.is_some() || patch.removed.is_some() {
                        self.tiles.insert(key, patch);
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }
    /// 丢弃脏块并只回放与脏块相交的记录，其他块继续与历史版本共享。
    pub(crate) fn rebuild(&mut self, keys: &[TileKey], size: Dimensions, base: bool) {
        let set: HashSet<_> = keys.iter().copied().collect();
        for k in keys {
            self.tiles.remove(k);
        }
        for i in 0..self.records.len() {
            let r = self.records[i].clone();
            // 多层橡皮共用同一条轨迹，但只在本层实际相交的块重放。不能把别层命中
            // 的部分带到本层，否则局部重建会凭空新增空白块的擦痕。
            let affected: HashSet<_> = r.keys.iter().copied().filter(|k| set.contains(k)).collect();
            if !affected.is_empty() {
                self.apply(&r.mark, size, base, Some(&affected));
            }
        }
    }
    pub(crate) fn remove_hit(
        &mut self,
        p: Point,
        tolerance: f64,
        size: Dimensions,
    ) -> Option<Vec<TileKey>> {
        let i = self.records.iter().rposition(|r| {
            let Mark::Paint(s) = &r.mark else {
                return false;
            };
            path_hit(&s.points, p, s.brush.diameter_px as f64 / 2. + tolerance)
        })?;
        let keys = self.records.remove(i).keys.clone();
        self.rebuild(&keys, size, false);
        Some(keys)
    }
}
