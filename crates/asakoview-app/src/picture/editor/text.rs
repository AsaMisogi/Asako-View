//! 文字是普通编辑步骤，只有选中时才临时分离出可拖动的小图。
//! 输入、配色、移动都不进历史，确认时只记录一次操作；取消原样恢复。
use super::*;

const HEIGHTS: [f32; 3] = [0.035, 0.065, 0.11];

/// 后续操作只可能裁剪、翻转或整 90° 旋转。保存文字所在画面到当前画面的
/// 两条坐标轴，鼠标按相反方向映射。即使裁剪后左上角已出界，仍能选中可见部分。
pub(super) struct Space {
    size: Dimensions,
    origin: Pos,
    x: Pos,
    y: Pos,
}

impl Space {
    pub(super) fn new(size: Dimensions, after: &[Op]) -> Self {
        let map = |(x, y): Pos| {
            let (mut x, mut y) = (x * size.0 as f32, y * size.1 as f32);
            let mut dims = size;
            for op in after {
                let (w, h) = (dims.0 as f32, dims.1 as f32);
                (x, y) = match op {
                    Op::Clockwise => (h - y, x),
                    Op::CounterClockwise => (y, w - x),
                    Op::FlipHorizontal => (w - x, y),
                    Op::FlipVertical => (x, h - y),
                    Op::Crop(_) => {
                        let (i, j) = op.crop_offset(dims);
                        (x - i as f32, y - j as f32)
                    }
                    _ => continue,
                };
                dims = op.output_size(dims);
            }
            (x / dims.0 as f32, y / dims.1 as f32)
        };
        let origin = map((0., 0.));
        let axis = |p| {
            let p = map(p);
            (p.0 - origin.0, p.1 - origin.1)
        };
        Self {
            size,
            origin,
            x: axis((1., 0.)),
            y: axis((0., 1.)),
        }
    }

    pub(super) fn project(&self, (x, y): Pos) -> Pos {
        (
            self.origin.0 + x * self.x.0 + y * self.y.0,
            self.origin.1 + x * self.x.1 + y * self.y.1,
        )
    }

    fn inverse(&self, (x, y): Pos) -> Pos {
        let onto =
            |(a, b): Pos| ((x - self.origin.0) * a + (y - self.origin.1) * b) / (a * a + b * b);
        (onto(self.x), onto(self.y))
    }

    fn extent(&self, (w, h): Dimensions) -> Pos {
        (w as f32 / self.size.0 as f32, h as f32 / self.size.1 as f32)
    }

    fn bounds(&self, stage: &Stage, at: Pos, size: Dimensions) -> Bounds<Pixels> {
        let (w, h) = self.extent(size);
        let a = stage.project(self.project(at));
        let b = stage.project(self.project((at.0 + w, at.1 + h)));
        Bounds::from_corners(
            point(a.x.min(b.x), a.y.min(b.y)),
            point(a.x.max(b.x), a.y.max(b.y)),
        )
    }

    /// 新文字或主动移动时尽量把整框留在图内；比画布还宽时从可见起点排字。
    fn clamp(&self, (x, y): Pos, size: Dimensions) -> Pos {
        let a = self.inverse((0., 0.));
        let b = self.inverse((1., 1.));
        let (w, h) = self.extent(size);
        let fit = |v: f32, a: f32, b: f32, n: f32| v.clamp(a.min(b), (a.max(b) - n).max(a.min(b)));
        (fit(x, a.0, b.0, w), fit(y, a.1, b.1, h))
    }
}

pub(super) struct Draft {
    key: u64,
    replace: Option<usize>,
    space: Space,
    at: Pos,
    // 鼠标按下时的抓取位置与对应文字原点。用总位移，不累加每一帧的取整误差。
    grab: Option<(Pos, Pos)>,
    pub(super) color: u32,
    pub(super) value: String,
    dimensions: Dimensions,
    background: Option<Image>,
    stamp: Option<Image>,
    rendered: Option<(usize, u32)>,
    pub(super) loading: bool,
}

impl Draft {
    pub(super) fn changed(&self, e: &Editor) -> bool {
        if let Some(i) = self.replace
            && let Op::Text(p, v, c, h) = &e.history.ops[i]
        {
            (*p, v, *c, *h) != (self.at, &self.value, self.color, HEIGHTS[e.weight])
        } else {
            !self.value.trim().is_empty()
        }
    }

    pub(super) fn release(self, cx: &mut App) {
        for image in [self.stamp, self.background].into_iter().flatten() {
            cx.drop_image(image, None);
        }
    }

    pub(super) fn moving(&self) -> bool {
        self.grab.is_some()
    }

    pub(super) fn texture(&self) -> Option<&Image> {
        self.background.as_ref()
    }

    fn bounds(&self, s: &Stage) -> Bounds<Pixels> {
        let mut b = self.space.bounds(s, self.at, self.dimensions);
        b.size.width = b
            .size
            .width
            .max(px(if self.value.is_empty() { 78. } else { 12. }));
        b.size.height = b.size.height.max(px(18.));
        b.dilate(px(5.)).intersect(&s.frame)
    }

    fn grab(&mut self, stage: &Stage, pos: Point<Pixels>) {
        let local = self.space.inverse(stage.inverse(pos));
        if !self.bounds(stage).dilate(px(4.)).contains(&pos) {
            // 保留原来的“点空白处重新定位”手势，抓住框内任意位置则不跳到左上角。
            self.at = self.space.clamp(local, self.dimensions);
        }
        self.grab = Some((local, self.at));
    }

    pub(super) fn drag(&mut self, s: &Stage, pos: Point<Pixels>, release: bool) {
        if let Some((start, at)) = self.grab {
            let p = self.space.inverse(s.inverse(pos));
            self.at = if p == start {
                at
            } else {
                self.space.clamp(
                    (at.0 + (p.0 - start.0), at.1 + (p.1 - start.1)),
                    self.dimensions,
                )
            };
        }
        if release {
            self.grab = None;
        }
    }

    pub(super) fn paint(&self, s: &Stage, w: &mut Window, t: Theme) {
        let bounds = self.bounds(s);
        if let Some(image) = &self.stamp
            && !self.value.is_empty()
        {
            let b = self.space.bounds(s, self.at, self.dimensions);
            let _ = w.paint_image(b, b, Default::default(), image.clone(), 0, false);
        } else if self.value.is_empty() {
            let caret = Bounds::new(
                bounds.origin + point(px(5.), px(5.)),
                size(px(2.), (bounds.size.height - px(10.)).max(px(1.))),
            );
            w.paint_quad(gpui::fill(caret, rgb(self.color)));
        }
        // 双线在亮、暗和透明背景上均可辨，不给最终图片添加底色或边线。
        w.paint_quad(gpui::outline(
            bounds.dilate(px(1.)),
            rgb(0xffffff),
            Default::default(),
        ));
        w.paint_quad(gpui::outline(bounds, t.accent, Default::default()));
        for pt in [
            bounds.origin,
            bounds.top_right(),
            bounds.bottom_left(),
            bounds.bottom_right(),
        ] {
            let handle = Bounds::centered_at(pt, size(px(6.), px(6.)));
            w.paint_quad(gpui::fill(handle, rgb(0xffffff)));
            w.paint_quad(gpui::outline(handle, t.accent, Default::default()));
        }
    }
}

impl Editor {
    pub(super) fn text_button(&self) -> &'static str {
        if self.text.as_ref().is_some_and(|d| d.replace.is_some()) {
            tr("应用")
        } else {
            tr("放置文字")
        }
    }

    /// 仅在文字工具按下时命中检测；最后绘制的文字优先，无需给所有笔迹常驻建索引。
    fn text_at(&self, pos: Point<Pixels>) -> Option<(usize, Space, Dimensions)> {
        let ops = &self.history.ops;
        let original = self.preview.as_ref()?.original.dimensions();
        for (i, op) in ops.iter().enumerate().rev() {
            let Op::Text(at, value, _, height) = op else {
                continue;
            };
            let size = ops[..i].iter().fold(original, |s, o| o.output_size(s));
            let space = Space::new(size, &ops[i + 1..]);
            let Ok(dimensions) = engine::text_size(size, value, *height) else {
                continue;
            };
            let b = space.bounds(&self.stage, *at, dimensions);
            if b.intersects(&self.stage.frame) && b.dilate(px(5.)).contains(&pos) {
                return Some((i, space, dimensions));
            }
        }
        None
    }
}

impl WorkspaceWindow {
    /// 切到别的标签时输入栏会被重用，文字内容留在所属图片；回来后恢复输入。
    /// 临时打开自定义色板时，底层文字仍从被暂存的输入栏读取，不能把 HEX 当成文字。
    pub(super) fn prepare_text(&mut self, id: TabId, cx: &mut Context<Self>) {
        let Some(d) = &pic(cx, id).editor.text else {
            return;
        };
        if self.modal == Modal::None {
            self.modal = Modal::PictureText;
            self.field.set(&d.value);
        }
        if self.modal == Modal::PictureText {
            let value = &self
                .brush
                .as_ref()
                .map_or(&self.field, |d| &d.previous)
                .value;
            refresh(id, cx.entity_id(), value, cx);
        }
    }

    pub(super) fn start_text(&mut self, id: TabId, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let palette = app(cx).config.brushes.picture_colors;
        let e = &mut pic_mut(cx, id).editor;
        let Some(p) = &e.preview else { return };
        if self.modal == Modal::PictureText
            && let Some(d) = &mut e.text
        {
            d.grab(&e.stage, pos);
            return;
        }
        let mut value = String::new();
        let mut color = palette[e.color_slot];
        let mut at = e.stage.inverse(pos);
        let (replace, space, dimensions) = if let Some((i, space, dimensions)) = e.text_at(pos)
            && let Op::Text(origin, old, rgb, height) = &e.history.ops[i]
        {
            at = *origin;
            value.clone_from(old);
            color = *rgb;
            // 旧色板已调整时保持原笔迹颜色；重新选色才更新。
            if let Some(slot) = palette.iter().position(|&c| c == color) {
                e.color_slot = slot;
            }
            if let Some(weight) = HEIGHTS.iter().position(|f| f == height) {
                e.weight = weight;
            }
            (Some(i), space, dimensions)
        } else {
            let size = p.current.dimensions();
            let h = (size.0.min(size.1) as f32 * HEIGHTS[e.weight])
                .ceil()
                .max(1.) as u32;
            let dimensions = ((h * 3).min(size.0), h);
            let space = Space::new(size, &[]);
            at = space.clamp(at, dimensions);
            (None, space, dimensions)
        };
        self.field.set(&value);
        self.modal = Modal::PictureText;
        let grab = Some((space.inverse(e.stage.inverse(pos)), at));
        let draft = Box::new(Draft {
            key: next_revision(),
            replace,
            space,
            at,
            grab,
            color,
            value,
            dimensions,
            background: None,
            stamp: None,
            rendered: None,
            loading: false,
        });
        if let Some(old) = e.text.replace(draft) {
            old.release(cx);
        }
    }

    pub(super) fn cancel_text(&mut self, id: TabId, cx: &mut Context<Self>) {
        if let Some(draft) = pic_mut(cx, id).editor.text.take() {
            draft.release(cx);
        }
        self.modal = Modal::None;
    }

    pub(super) fn apply_text(&mut self, id: TabId, cx: &mut Context<Self>) {
        if self.field.is_composing() || self.field.value.trim().is_empty() {
            return;
        }
        let e = &pic(cx, id).editor;
        let Some(d) = &e.text else { return };
        let height = HEIGHTS[e.weight];
        // 预览第一次加载系统字体或遇到未覆盖字符时，保留整个草稿供用户更正。
        let dimensions = match engine::text_size(d.space.size, &self.field.value, height) {
            Ok(size) => size,
            Err(err) => {
                let err = diagnostics::reason(&err);
                self.notify(trf!("编辑失败：{err:#}", [err]), cx);
                return;
            }
        };
        // 快速粘贴后直接回车可能早于异步预览。提交时也用最终尺寸约束新文字的位置。
        let at = if d.replace.is_none() {
            d.space.clamp(d.at, dimensions)
        } else {
            d.at
        };
        let op = Op::Text(at, self.field.value.clone(), d.color, height);
        let step = if let Some(i) = d.replace {
            if let Op::Text(p, v, c, h) = &e.history.ops[i]
                && (*p, v, *c, *h) == (d.at, &self.field.value, d.color, height)
            {
                self.cancel_text(id, cx);
                return;
            }
            Step::Replace(i, op)
        } else {
            Step::Append(op)
        };
        self.cancel_text(id, cx);
        self.preview_step(id, step, cx);
    }
}

/// 输入法与颜色面板都走同一条绘制路径。最多一个进行中的排字任务，连续输入时取
/// 下一帧的最新值；旧文字只需在首次选中时从预览中擦除一次。鼠标移动不会触发任务。
fn refresh(id: TabId, owner: gpui::EntityId, value: &str, cx: &mut App) {
    let e = &mut pic_mut(cx, id).editor;
    let Some(d) = &mut e.text else { return };
    if d.value != value {
        value.clone_into(&mut d.value);
        d.rendered = None;
    }
    let style = (e.weight, d.color);
    if d.loading || d.rendered == Some(style) {
        return;
    }
    d.loading = true;
    d.rendered = Some(style);
    let (key, rev) = (d.key, e.revision);
    let (size, value) = (d.space.size, d.value.clone());
    let mut clean = None;
    let mut turns = vec![];
    if let Some(i) = d.replace {
        if d.background.is_none()
            && let Some(p) = &e.preview
        {
            let mut ops = e.history.ops.clone();
            ops.remove(i);
            clean = Some((p.original.clone(), ops));
        }
        turns.extend(
            e.history.ops[i + 1..]
                .iter()
                .filter(|op| {
                    matches!(
                        op,
                        Op::FlipHorizontal
                            | Op::FlipVertical
                            | Op::Clockwise
                            | Op::CounterClockwise
                    )
                })
                .cloned(),
        );
    }
    let task = cx.background_spawn(async move {
        let background = clean
            .map(|(p, ops)| engine::render((*p).clone(), &ops).map(raster::texture))
            .transpose()?;
        let height = HEIGHTS[style.0];
        let (dimensions, stamp) = if value.is_empty() {
            let h = (size.0.min(size.1) as f32 * height).ceil().max(1.) as u32;
            (((h * 3).min(size.0), h), None)
        } else {
            let stamp = engine::text_stamp(size, &value, style.1, height)?;
            (
                stamp.dimensions(),
                Some(raster::texture(engine::render(stamp, &turns)?)),
            )
        };
        Ok::<_, anyhow::Error>((background, dimensions, stamp))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let Some(e) = pending(cx, id, rev) else {
                return;
            };
            let Some(d) = e.text.as_mut().filter(|d| d.key == key) else {
                return;
            };
            d.loading = false;
            match result {
                Ok((background, dimensions, stamp)) => {
                    if let Some(image) = background {
                        d.background = Some(image);
                    }
                    d.dimensions = dimensions;
                    if d.replace.is_none() {
                        d.at = d.space.clamp(d.at, dimensions);
                    }
                    if let Some(old) = std::mem::replace(&mut d.stamp, stamp) {
                        cx.drop_image(old, None);
                    }
                }
                Err(_) => {
                    // 临时输入法组合串可能尚无对应字形。确认时才提示错误，避免干扰接下来的输入。
                    if let Some(old) = d.stamp.take() {
                        cx.drop_image(old, None);
                    }
                }
            }
            cx.notify(owner);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotated_and_cropped_box_tracks_its_original_position() {
        let ops = [
            Op::Crop([(0.25, 0.), (0.75, 1.)]),
            Op::Clockwise,
            Op::FlipVertical,
        ];
        let space = Space::new((800, 600), &ops);
        let at = space.project((0.375, 0.25));
        assert_eq!(at, (0.75, 0.75));
        assert_eq!(space.inverse(at), (0.375, 0.25));
        assert_eq!(space.clamp((0., 0.), (80, 60)), (0.25, 0.));
        assert_eq!(space.clamp((1., 1.), (80, 60)), (0.65, 0.9));
    }
}
