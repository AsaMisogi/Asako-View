//! 选框独立于像素层；浮动选区只保存非空片段。预览在 COW 工作副本上进行，
//! Esc 丢弃片段即可；确认时才在同一事务中清除源区并把片段落回原层。
use super::{
    compose::{self, PixelRect},
    doc::{Bitmap, EditDocument, EditSource, LayerId, LayerKind},
    geometry::{CropAspect, Rect},
    raster::{Mark, alpha, mul},
};
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    pub rect: Rect,
    pub elliptical: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sample {
    Current,
    Merged,
}

impl Selection {
    pub fn rectangle(rect: Rect) -> Self {
        Self {
            rect,
            elliptical: false,
        }
    }
    pub fn ellipse(rect: Rect) -> Self {
        Self {
            rect,
            elliptical: true,
        }
    }
    pub fn translated(self, dx: f64, dy: f64) -> Self {
        Self {
            rect: self.rect.translate(dx, dy),
            ..self
        }
    }
    /// 矩形直接计算像素交面积；椭圆内部和外部快速判定，仅在边界做子像素积分。
    pub fn coverage(&self, x: u32, y: u32) -> u8 {
        let r = self.rect;
        let Some(p) = r.intersect(Rect::new(x as f64, y as f64, 1., 1.)) else {
            return 0;
        };
        if !self.elliptical {
            return alpha((p.w * p.h) as f32);
        }
        let (cx, cy) = r.center();
        let norm = |dx: f64, dy: f64| (2. * dx / r.w).powi(2) + (2. * dy / r.h).powi(2);
        let (dx, dy) = ((x as f64 + 0.5 - cx).abs(), (y as f64 + 0.5 - cy).abs());
        if norm(dx + 0.5, dy + 0.5) <= 1. {
            return 255;
        }
        if norm((dx - 0.5).max(0.), (dy - 0.5).max(0.)) >= 1. {
            return 0;
        }
        let mut area = 0.;
        for j in 0..8 {
            let v = (p.y + (j as f64 + 0.5) * p.h / 8. - cy) * 2. / r.h;
            let u = r.w * 0.5 * (1. - v * v).max(0.).sqrt();
            area += ((cx + u).min(p.right()) - (cx - u).max(p.x)).max(0.);
        }
        alpha((area * p.h / 8.) as f32)
    }
    pub fn copy(&self, doc: &EditDocument, source: &EditSource, sample: Sample) -> Result<Bitmap> {
        let r = PixelRect::clipped(self.rect, doc.dimensions()).context("选区在画布之外")?;
        let layer = if sample == Sample::Current {
            Some(doc.current()?.id())
        } else {
            None
        };
        let mut image = compose::read_document(doc, source, r, layer, &|| true)?;
        for (x, y, p) in image.enumerate_pixels_mut() {
            p[3] = mul(p[3], self.coverage(x + r.x, y + r.y));
        }
        Bitmap::new(image, (r.x as i32, r.y as i32)).context("选区中没有可见像素")
    }
    pub fn copy_to_layer(
        &self,
        doc: &mut EditDocument,
        source: &EditSource,
        sample: Sample,
        name: impl Into<String>,
    ) -> Result<LayerId> {
        let bitmap = self.copy(doc, source, sample)?;
        Ok(doc.add(name, LayerKind::Bitmap(bitmap)))
    }
    pub fn delete(&self, doc: &mut EditDocument) -> Result<()> {
        doc.mark(doc.current()?.id(), Mark::Clear(*self))?;
        Ok(())
    }
    pub fn fill(&self, doc: &mut EditDocument, mut color: [u8; 4], opacity: f32) -> Result<()> {
        color[3] = mul(color[3], alpha(opacity));
        doc.mark(doc.current()?.id(), Mark::Fill(*self, color))?;
        Ok(())
    }
    pub fn crop(&self, doc: &mut EditDocument) -> Result<()> {
        let (m, _) = doc.composition.expanded(doc.dimensions())?;
        let r = self
            .rect
            .intersect(Rect::canvas(doc.dimensions()))
            .context("选区在画布之外")?;
        doc.composition.crop = Some(m.bounds(r));
        doc.composition.aspect = CropAspect::Free;
        doc.composition.auto_inscribe = false;
        Ok(())
    }
    pub fn float(&self, doc: &EditDocument, source: &EditSource) -> Result<FloatingSelection> {
        let target = doc.current()?;
        target.editable_pixels()?;
        Ok(FloatingSelection {
            target: target.id(),
            area: *self,
            bitmap: self.copy(doc, source, Sample::Current)?,
            delta: (0, 0),
        })
    }
}

#[derive(Clone, Debug)]
pub struct FloatingSelection {
    target: LayerId,
    area: Selection,
    bitmap: Bitmap,
    pub delta: (i32, i32),
}
impl FloatingSelection {
    pub fn area(&self) -> Selection {
        self.area
            .translated(self.delta.0 as f64, self.delta.1 as f64)
    }
    pub fn preview(&self, doc: &EditDocument) -> Result<EditDocument> {
        let mut draft = doc.clone();
        self.commit(&mut draft)?;
        Ok(draft)
    }
    pub fn commit(&self, doc: &mut EditDocument) -> Result<()> {
        if self.delta == (0, 0) {
            return Ok(());
        }
        ensure!(doc.current()?.id() == self.target, "已切换图层，请重新选取");
        let mut bitmap = self.bitmap.clone();
        bitmap.offset.0 = bitmap
            .offset
            .0
            .checked_add(self.delta.0)
            .context("横向偏移过大")?;
        bitmap.offset.1 = bitmap
            .offset
            .1
            .checked_add(self.delta.1)
            .context("纵向偏移过大")?;
        doc.mark(self.target, Mark::Move(self.area, bitmap))?;
        Ok(())
    }
}
