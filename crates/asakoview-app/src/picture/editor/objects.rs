//! 选择框与检查器使用同一个选层。指针操作只在抬起时提交，方向键每次一笔。
use super::*;
use geometry::Handle;

pub(super) fn handle_at(r: Area, p: XY, scale: f64) -> Option<Handle> {
    use Handle::*;
    r.handles()
        .into_iter()
        .zip([
            TopLeft,
            Top,
            TopRight,
            Right,
            BottomRight,
            Bottom,
            BottomLeft,
            Left,
        ])
        .map(|(q, h)| ((q.0 - p.0).hypot(q.1 - p.1) * scale, h))
        .filter(|(d, _)| *d <= 9.)
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, h)| h)
}

// 只缓存当前不可变快照的索引；切换草稿或选层后即失效，历史分叉复用 ID 也不会误中。
#[derive(Default)]
pub(super) struct RenderInfo {
    key: Option<(u64, Option<LayerId>, Tool)>,
    current: Option<usize>,
    rect: Option<Area>,
    adjustment: Adjustment,
}
impl Editor {
    fn render_key(&self) -> Option<(u64, Option<LayerId>, Tool)> {
        Some((self.tiles.epoch, self.doc()?.selected(), self.tool))
    }
    pub(super) fn prepare_info(&mut self) {
        let key = self.render_key();
        if self.render_info.key == key {
            return;
        }
        let Some(d) = self.doc() else {
            self.render_info = Default::default();
            return;
        };
        let current = d.layers().iter().position(|l| Some(l.id()) == d.selected());
        let rect = if matches!(self.tool, Tool::Move | Tool::Shape) {
            d.selected().and_then(|id| d.layer_bounds(id))
        } else {
            None
        };
        self.render_info = RenderInfo {
            key,
            current,
            rect,
            adjustment: Self::adjustment_of(d),
        };
    }
    pub(super) fn current_layer(&self) -> Option<&Layer> {
        let d = self.doc()?;
        if self.render_info.key == self.render_key() {
            d.layers().get(self.render_info.current?)
        } else {
            d.current().ok()
        }
    }
    fn adjustment_of(d: &EditDocument) -> Adjustment {
        match Self::adjustment(d).map(Layer::kind) {
            Some(LayerKind::Adjustment(a)) => *a,
            _ => Default::default(),
        }
    }
    pub(super) fn adjustment_value(&self) -> Adjustment {
        if self.render_info.key == self.render_key() {
            self.render_info.adjustment
        } else {
            self.doc().map(Self::adjustment_of).unwrap_or_default()
        }
    }
    pub(super) fn select_layer(&mut self, id: LayerId) -> Result<()> {
        self.unlock_move = false;
        self.picker = None;
        self.selection_epoch = next_revision();
        self.base.as_mut().unwrap().select(id)?;
        // 当前图片独有的贴图可能不存在于批量样板中。
        let history = self.history.stack.as_mut().unwrap();
        if history.document().layer(id).is_ok() {
            history.select(id)?;
        }
        self.sync_object();
        Ok(())
    }
    pub(super) fn inspect(&mut self) {
        self.panel = Panel::Properties;
        self.inspector_scroll.set_offset(Default::default());
    }
    pub(crate) fn foreground(&self) -> u32 {
        let [r, g, b, _] = self.options.color;
        u32::from_be_bytes([0, r, g, b])
    }
    pub(super) fn object_rect(&self) -> Option<Area> {
        let d = self.doc()?;
        let l = self.current_layer()?;
        if self.selection_active() || matches!(l.kind(), LayerKind::Text(_)) {
            return None;
        }
        if !l.visible() || l.locked() || self.typing() || self.comparison.is_some() {
            return None;
        }
        match (self.tool, l.kind()) {
            (Tool::Move, _) => (),
            (Tool::Shape, LayerKind::Shape(s))
                if self.options.show_shape_controls && s.kind == self.options.kind => {}
            _ => return None,
        }
        if let Some(m) = &self.motion {
            return Some(m.rect);
        }
        if self.render_info.key == self.render_key() {
            self.render_info.rect
        } else {
            d.layer_bounds(l.id())
        }
    }
    pub(super) fn inspector_tool(&self) -> Tool {
        if self.selection_active() {
            return Tool::Marquee;
        }
        if self.tool != Tool::Move {
            return self.tool;
        }
        match self.current_layer().map(Layer::kind) {
            Some(LayerKind::Shape(_)) => Tool::Shape,
            Some(LayerKind::Text(_)) => Tool::Text,
            Some(LayerKind::Effect(_)) => Tool::Effect,
            Some(LayerKind::Adjustment(_)) => Tool::Adjust,
            _ => Tool::Move,
        }
    }
    // 只在选层、换工具和历史切换时读取对象值；渲染期间不覆盖尚未提交的控件值。
    pub(super) fn sync_object(&mut self) {
        let Some(l) = self.base.as_ref().and_then(|d| d.current().ok()) else {
            return;
        };
        let o = &mut self.options;
        match (self.tool, l.kind()) {
            (Tool::Move | Tool::Shape, LayerKind::Shape(s)) => {
                o.kind = s.kind;
                o.inset = s.inset_px;
                o.color = s.fill.unwrap_or(s.stroke);
                let style = o.shape_mut();
                if s.width_px > 0. {
                    style.width = s.width_px;
                }
                style.fill = s.fill.is_some();
                style.opacity = l.opacity();
            }
            (Tool::Move, LayerKind::Text(t)) => {
                o.font = t.clone();
                o.font.text.clear();
                o.color = t.color;
            }
            (Tool::Move, LayerKind::Effect(e)) => {
                o.gaussian = matches!(e.filter, Filter::Gaussian { .. });
                match e.filter {
                    Filter::Mosaic { block_px } => {
                        o.block = block_px;
                        o.mosaic_alpha = l.opacity();
                    }
                    Filter::Gaussian { sigma_px } => {
                        o.sigma = sigma_px;
                        o.blur_alpha = l.opacity();
                    }
                }
            }
            _ => {}
        }
    }
    pub(super) fn update_object(&mut self, done: bool) -> Result<()> {
        if self.typing() {
            return self.style_text();
        }
        if let Some(sel) = self.effect {
            return self.preview_effect(sel);
        }
        if !matches!(self.tool, Tool::Move | Tool::Shape) {
            return Ok(());
        }
        let Some(mut d) = self.base.clone() else {
            return Ok(());
        };
        let Ok(l) = d.current() else { return Ok(()) };
        let id = l.id();
        if l.locked() {
            return Ok(());
        }
        let o = &self.options;
        match l.kind() {
            LayerKind::Shape(s) if s.kind == o.kind => {
                let layer = self.shape(s.start, s.end);
                d.replace_object(id, layer.kind().clone())?;
                d.set_opacity(id, layer.opacity())?;
            }
            LayerKind::Text(t) if self.tool == Tool::Move => {
                let mut edited = o.font.clone();
                edited.position = t.position;
                edited.text.clone_from(&t.text);
                d.replace_object(id, LayerKind::Text(edited))?;
                d.layer(id)?.text_layout()?;
            }
            LayerKind::Effect(_) if self.tool == Tool::Move => {
                d.set_effect_filter(id, o.filter())?;
                d.set_opacity(id, o.effect_opacity())?;
            }
            _ => return Ok(()),
        }
        self.set_draft(d.clone());
        if done {
            self.commit(d)?;
        }
        Ok(())
    }
    pub(super) fn adjustment(doc: &EditDocument) -> Option<&Layer> {
        let enabled =
            |l: &&Layer| matches!(l.kind(), LayerKind::Adjustment(_)) && !l.locked() && l.visible();
        doc.current()
            .ok()
            .filter(enabled)
            .or_else(|| doc.layers().iter().rev().find(enabled))
    }
    pub(super) fn nudge(&mut self, dx: f64, dy: f64) -> Result<()> {
        if self.inspector_tool() == Tool::Text
            && let Some(t) = self.text_object()
        {
            let mut t = t.clone();
            t.position.0 += dx;
            t.position.1 += dy;
            self.change(|d| d.replace_object(d.current()?.id(), LayerKind::Text(t)))?;
        } else if let Some(r) = self.object_rect() {
            self.change(|d| d.resize_layer(d.current()?.id(), r.translate(dx, dy)))?;
        }
        Ok(())
    }
}
