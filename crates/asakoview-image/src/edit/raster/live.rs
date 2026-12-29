//! 实时手势独占工作副本，视口随时可借用 preview 或克隆快照送到后台。
//! 鼠标按下就 push 一次，移动继续 push；取消只需丢弃手势，抬手才进入历史。
use super::{BLOCK, Brush, LiveStroke, Patch, Span, TileKey, blocks, mul};
use crate::edit::{
    compose::{self, PixelRect},
    doc::{EditDocument, EditHistory, Effect, EffectMask, Filter, Layer, LayerId, LayerKind},
    geometry::{Point, Rect},
};
use anyhow::{Result, ensure};
use image::Rgba;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EraseTarget {
    /// 不依赖当前选择。即使背景已经解锁，也只擦可见且未锁定的标注。
    #[default]
    Annotations,
    /// 严格限于落笔时选中的图层，允许对已解锁背景做 destination-out。
    CurrentLayer,
}

fn validate_brush(brush: Brush) -> Result<()> {
    ensure!(
        brush.diameter_px.is_finite()
            && brush.diameter_px > 0.
            && brush.hardness.is_finite()
            && brush.opacity.is_finite(),
        "笔刷参数无效"
    );
    Ok(())
}

/// 不同于 UI 的 finish → 自有提交入口，直接用内核历史时要防止旧草稿覆盖新操作。
fn submit(
    history: &mut EditHistory,
    original: &EditDocument,
    finished: Option<EditDocument>,
) -> Result<bool> {
    let Some(draft) = finished else {
        return Ok(false);
    };
    let now = history.document();
    ensure!(
        Arc::ptr_eq(&original.layers, &now.layers)
            && original.composition == now.composition
            && original.selected == now.selected,
        "落笔后文档已更改，请重新操作"
    );
    history.transaction(|d| {
        *d = draft;
        Ok(true)
    })
}

/// 只记录最后一次 push 的像素变化。原图块键用于已有缓存；投影视口时直接用小范围，
/// 保留层序、旋转、裁剪、缩放和上方滤镜的依赖，最终按 768 网格去重。
#[derive(Default)]
struct Frame(Vec<(usize, Rect)>);
impl Frame {
    fn keys(&self, doc: &EditDocument) -> Vec<TileKey> {
        self.0
            .iter()
            .filter_map(|(_, r)| r.intersect(Rect::canvas(doc.size)))
            .flat_map(blocks)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    fn tiles(&self, doc: &EditDocument, scale: f64) -> Result<Vec<PixelRect>> {
        compose::dirty_regions(doc, self.0.iter().copied(), scale)
    }
}

struct Erasable {
    index: usize,
    bounds: Rect,
    touched: BTreeSet<TileKey>,
    // 只缓存笔尖最近经过的一块，不随轨迹长度把整张文字/矢量层光栅化。
    outline: Option<(TileKey, Vec<u8>)>,
}
impl Erasable {
    fn overlaps(&mut self, layer: &Layer, span: Span) -> Result<bool> {
        if self.bounds.intersect(span.rect()).is_none() {
            return Ok(false);
        }
        if matches!(layer.kind, LayerKind::Shape(_) | LayerKind::Text(_))
            && self.outline.as_ref().is_none_or(|(k, _)| *k != span.key)
        {
            self.outline = Some((span.key, compose::object_alpha(layer, span.key)?));
        }
        let y = span.y;
        Ok((span.x0..span.x1).any(|x| {
            let raster = layer.raster();
            match &layer.kind {
                LayerKind::Background => {
                    raster.keep(x, y) != 0 || raster.pixel_alpha(x, y, Rgba([0; 4])) != 0
                }
                LayerKind::Paint => raster.pixel_alpha(x, y, Rgba([0; 4])) != 0,
                LayerKind::Bitmap(b) => raster.pixel_alpha(x, y, b.pixel(x, y)) != 0,
                LayerKind::Effect(e) => mul(e.mask.coverage(x, y), raster.keep(x, y)) != 0,
                LayerKind::Text(_) | LayerKind::Shape(_) => self
                    .outline
                    .as_ref()
                    .is_some_and(|(_, a)| a[((y % BLOCK) * BLOCK + x % BLOCK) as usize] != 0),
                LayerKind::Adjustment(_) => false,
            }
        }))
    }
}

pub struct LiveErase {
    original: EditDocument,
    draft: EditDocument,
    live: LiveStroke,
    targets: Vec<Erasable>,
    frame: Frame,
}

impl LiveErase {
    pub fn new(doc: &EditDocument, brush: Brush, target: EraseTarget) -> Result<Self> {
        validate_brush(brush)?;
        if target == EraseTarget::CurrentLayer {
            doc.current()?.check_stroke(true)?;
        }
        let canvas = Rect::canvas(doc.size);
        let mut targets = vec![];
        for (index, layer) in doc.layers().iter().enumerate() {
            let eligible = match target {
                EraseTarget::Annotations => {
                    layer.visible
                        && layer.opacity > 0.
                        && !layer.locked
                        && !matches!(layer.kind, LayerKind::Background | LayerKind::Adjustment(_))
                }
                EraseTarget::CurrentLayer => Some(layer.id) == doc.selected,
            };
            if !eligible {
                continue;
            }
            // 贴图外仍可能有补画，绘制层也不应在每次落笔前遍历所有历史墨迹。
            let bounds = match &layer.kind {
                LayerKind::Shape(s) => s.bounds(),
                LayerKind::Text(_) => layer.text_layout()?.bounds,
                LayerKind::Effect(e) => {
                    let Some(b) = e.mask.bounds() else { continue };
                    b
                }
                LayerKind::Bitmap(b) if layer.raster.tile_count() == 0 => b.bounds(),
                _ => canvas,
            };
            if let Some(bounds) = bounds.intersect(canvas) {
                targets.push(Erasable {
                    index,
                    bounds,
                    touched: BTreeSet::new(),
                    outline: None,
                });
            }
        }
        Ok(Self {
            original: doc.clone(),
            draft: doc.clone(),
            live: LiveStroke::new(doc.size, brush),
            targets,
            frame: Frame::default(),
        })
    }

    /// 首点是起终点相同的胶囊，无需等待 MouseMove。返回本段实际触及各层的
    /// 256 原图块的并集；重复扫过同一点不会二次扣除半透明笔刷的流量。
    pub fn push(&mut self, point: Point) -> Result<Vec<TileKey>> {
        ensure!(point.0.is_finite() && point.1.is_finite(), "笔迹坐标无效");
        self.frame.0.clear();
        let mut groups = BTreeMap::<TileKey, Vec<Span>>::new();
        self.live
            .push_spans(point, |span| groups.entry(span.key).or_default().push(span));
        for target in &mut self.targets {
            let layer = &self.original.layers[target.index];
            let base = !matches!(layer.kind, LayerKind::Paint);
            for (&key, spans) in &groups {
                let old = layer.raster.patch(key);
                if !base && old.is_none() {
                    continue;
                }
                let coverage = &self.live.mask.tiles[&key];
                for &span in spans {
                    if !target.overlaps(layer, span)? {
                        continue;
                    }
                    let draft = &mut Arc::make_mut(&mut self.draft.layers)[target.index];
                    let dst = Arc::make_mut(&mut draft.raster)
                        .tiles
                        .entry(key)
                        .or_default();
                    dst.erase_span(old, span, coverage, base);
                    target.touched.insert(key);
                    self.frame.0.push((target.index, span.rect()));
                }
            }
        }
        Ok(self.frame.keys(&self.draft))
    }

    pub fn preview(&self) -> &EditDocument {
        &self.draft
    }
    pub fn dirty_tiles(&self, scale: f64) -> Result<Vec<PixelRect>> {
        self.frame.tiles(&self.draft, scale)
    }

    /// 复用已算好的草稿，只补可重放的轨迹。无命中返回 None，UI 无需制造空撤销步。
    pub fn finish(mut self) -> Option<EditDocument> {
        if self.targets.iter().all(|t| t.touched.is_empty()) {
            return None;
        }
        let mark = self.live.finish(None);
        let layers = Arc::make_mut(&mut self.draft.layers);
        for t in self.targets.into_iter().filter(|t| !t.touched.is_empty()) {
            let keys: Vec<_> = t.touched.into_iter().collect();
            Arc::make_mut(&mut layers[t.index].raster).record(mark.clone(), &keys);
        }
        Some(self.draft)
    }
    /// 多个受影响层作为同一个事务保存。false 表示整笔没有命中。
    pub fn commit(self, history: &mut EditHistory) -> Result<bool> {
        submit(history, &self.original.clone(), self.finish())
    }
}

impl Patch {
    /// 只恢复本段覆盖率增大的像素，而非整块回拷。旧版本来自落笔快照而非上一帧，
    /// 因此软边往返多次也与一次性回放整条轨迹完全一致。
    fn erase_span(&mut self, old: Option<&Self>, span: Span, coverage: &[u8], base: bool) {
        let y = span.y % BLOCK;
        for x in span.x0..span.x1 {
            let x = x % BLOCK;
            let i = (y * BLOCK + x) as usize;
            if let (Some(ink), Some(prev)) = (&mut self.ink, old.and_then(|p| p.ink.as_ref())) {
                Arc::make_mut(ink)[(x, y)] = prev[(x, y)];
            }
            if let Some(removed) = &mut self.removed {
                Arc::make_mut(removed)[i] = 255 - old.map_or(255, |p| p.keep(x, y));
            }
            self.apply(i, None, coverage[i], base);
        }
    }
}

/// 一笔一个可独立调参、移动、擦除和撤销的效果层。只保存蒙版，不把当前底图或
/// 滤镜结果烘焙进图层；下层内容变化后，会从同一份蒙版重新计算。
pub struct LiveEffectStroke {
    original: EditDocument,
    draft: EditDocument,
    index: usize,
    brush: Brush,
    last: Option<Point>,
    frame: Frame,
}

impl LiveEffectStroke {
    pub fn new(doc: &EditDocument, filter: Filter, brush: Brush) -> Result<Self> {
        filter.validate()?;
        validate_brush(brush)?;
        let name = match filter {
            Filter::Mosaic { .. } => "马赛克画笔",
            Filter::Gaussian { .. } => "模糊画笔",
        };
        let mut draft = doc.clone();
        draft.add(
            name,
            LayerKind::Effect(Effect {
                filter,
                mask: EffectMask::Brush(Arc::default()),
            }),
        );
        Ok(Self {
            original: doc.clone(),
            index: doc.layers.len(),
            draft,
            brush,
            last: None,
            frame: Frame::default(),
        })
    }
    pub fn layer_id(&self) -> LayerId {
        self.draft.layers[self.index].id
    }
    pub fn preview(&self) -> &EditDocument {
        &self.draft
    }

    /// 返回本段新增覆盖区所需的 256 原图块，含高斯外沿或完整马赛克网格。
    /// 首点立即成圆；同一笔按最大覆盖率合并，拖动采样频率不影响最终强度。
    pub fn push(&mut self, point: Point) -> Result<Vec<TileKey>> {
        ensure!(point.0.is_finite() && point.1.is_finite(), "笔迹坐标无效");
        self.frame.0.clear();
        let from = self.last.replace(point).unwrap_or(point);
        let layer = &mut Arc::make_mut(&mut self.draft.layers)[self.index];
        let LayerKind::Effect(Effect {
            filter,
            mask: EffectMask::Brush(mask),
        }) = &mut layer.kind
        else {
            unreachable!("手势独占新增的画笔效果层")
        };
        Arc::make_mut(mask).sweep_clipped(self.draft.size, from, point, self.brush, None, |span| {
            self.frame
                .0
                .push((self.index, compose::footprint(*filter, span.rect())));
        });
        if !self.frame.0.is_empty() {
            // same_pixels 以 layout 的 Arc 身份标识对象内容，不能让前后两帧共享旧标记。
            layer.layout = Arc::default();
        }
        Ok(self.frame.keys(&self.draft))
    }

    pub fn dirty_tiles(&self, scale: f64) -> Result<Vec<PixelRect>> {
        self.frame.tiles(&self.draft, scale)
    }
    pub fn finish(self) -> Option<EditDocument> {
        (self.draft.layers[self.index].pixel_bytes() != 0).then_some(self.draft)
    }
    pub fn commit(self, history: &mut EditHistory) -> Result<bool> {
        submit(history, &self.original.clone(), self.finish())
    }
}
