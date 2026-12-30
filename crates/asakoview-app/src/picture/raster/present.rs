//! 候场记录的是画布的绘制命令，不是上一页的文件路径。小地图、缩放动画、
//! 预读回收都不能改变已经交给用户看的那一帧。仅克隆 Arc，不读回 GPU。
use super::*;

#[derive(Clone)]
pub(in crate::picture) struct Hit {
    pub index: usize,
    pub path: PathBuf,
    pub plan: DisplayPlan,
    pub stamp: Option<SourceStamp>,
    pub color: color::DisplayColor,
    // 在线页没有可回读的用户文件。只让菜单临时钉住正式画面，不钉住源、临时路径或拖动微图。
    pub remote_frame: Option<Image>,
    bounds: Bounds<Pixels>,
    source: Bounds<Pixels>,
    rotation: affine::Rotation,
}

pub(in crate::picture) struct Draw {
    pub image: Image,
    target: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    projection: Projection,
}
#[derive(Clone, Copy)]
pub(super) struct Projection {
    pub rotation: affine::Rotation,
    pub center: Point<Pixels>,
    pub sampling: gpui::ImageSamplingMode,
}

impl Draw {
    fn paint(&self, w: &mut Window, offset: Point<Pixels>) {
        let mut clip = self.clip;
        let mut target = self.target;
        clip.origin += offset;
        target.origin += offset;
        w.with_content_mask(Some(gpui::ContentMask { bounds: clip }), |w| {
            let opts = self.projection.rotation.options(
                self.projection.center + offset,
                w.scale_factor(),
                self.projection.sampling,
            );
            draw(w, target, &self.image, opts)
        });
    }
}

pub(in crate::picture) struct PresentedSpread {
    // 目录扫描总是换 Arc，即使路径和页数没变也不会把老下标当新下标。
    files: Arc<Vec<PathBuf>>,
    index: usize,
    double: bool,
    rtl: bool,
    area: Bounds<Pixels>,
    dpi: f32,
    offset: Point<Pixels>,
    hits: Vec<Hit>,
    pub draws: Vec<Draw>,
    // 缓存先淘汰、画面后切换时，图集释放推迟到下一次真正提交。
    retired: Vec<Image>,
    readable_since: Option<Instant>,
}

impl PresentedSpread {
    pub(in crate::picture) fn matches(&self, p: &Picture) -> bool {
        Arc::ptr_eq(&self.files, &p.files)
            && self.index == p.index
            && self.double == p.paired(p.index)
            && self.rtl == p.right_to_left()
    }
    fn replay(&self, area: Bounds<Pixels>, w: &mut Window) {
        // 改变窗口大小、侧栏或时间轴时仍按实像素居中，不拉伸旧画面。
        let offset = area.center() - self.area.center();
        for op in &self.draws {
            op.paint(w, offset);
        }
    }
}

impl Picture {
    pub(in crate::picture) fn displayed_index(&self) -> usize {
        self.presented
            .as_ref()
            .filter(|f| Arc::ptr_eq(&f.files, &self.files) && !f.draws.is_empty())
            .map_or(self.index, |f| f.index)
    }

    /// F10 依据最后实际呈现的整组边界；双页、RTL 和候场帧都不靠文件尺寸猜位置。
    pub(crate) fn projection(&self) -> Option<chrome_layout::Rect> {
        let f = self.presented.as_ref()?;
        let b = f.hits.iter().map(|h| h.bounds).reduce(|a, b| a.union(&b))?;
        let origin = b.origin + f.offset - f.area.origin;
        Some(chrome_layout::Rect {
            x: origin.x.into(),
            y: origin.y.into(),
            w: b.size.width.into(),
            h: b.size.height.into(),
        })
    }
    // 验证最终提交的屏幕坐标，而非用相机算法再算一遍预期结果。
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_bounds(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>, bool)> {
        let frame = self.presented.as_ref()?;
        Some((frame.area, frame.hits.first()?.bounds, self.handle_near))
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_readable(&self) -> bool {
        self.presented
            .as_ref()
            .is_some_and(|frame| frame.matches(self) && frame.readable_since.is_some())
    }
    #[cfg(feature = "smoke")]
    pub(crate) fn smoke_menu_index(&self) -> Option<usize> {
        self.menu_hit.as_ref().map(|h| h.index)
    }
    pub(crate) fn capture_picture_hit(&mut self, point: Point<Pixels>) -> bool {
        self.menu_hit = self.presented.as_ref().and_then(|frame| {
            frame
                .hits
                .iter()
                .find(|h| h.rotation.contains(h.source, point - frame.offset))
                .or_else(|| {
                    frame
                        .hits
                        .iter()
                        .filter(|h| !h.rotation.active())
                        .min_by_key(|h| h.index)
                })
                .cloned()
        });
        // 没有成功帧时仍允许对错误页操作；旋转后的三角留白不是图片。
        self.menu_hit.is_some() || self.presented.as_ref().is_none_or(|f| f.hits.is_empty())
    }
    pub(in crate::picture) fn action_hit(&self, modal: Modal) -> Option<Hit> {
        if matches!(modal, Modal::Bars(_)) {
            return self.menu_hit.clone();
        }
        self.presented
            .as_ref()?
            .hits
            .iter()
            .min_by_key(|h| h.index)
            .cloned()
    }

    pub(in crate::picture) fn can_hold(&self, dpi: f32) -> bool {
        self.presented.as_ref().is_some_and(|frame| {
            Arc::ptr_eq(&frame.files, &self.files) && frame.dpi == dpi && !frame.draws.is_empty()
        })
    }
    pub(super) fn remember_read(&mut self) {
        let Some(frame) = &self.presented else { return };
        if frame
            .readable_since
            .is_none_or(|at| at.elapsed() < Duration::from_millis(120))
        {
            return;
        }
        for hit in &frame.hits {
            if let Some(a) = self.assets.get_mut(&hit.path)
                && hit.stamp.is_some()
                && hit.stamp == a.file_stamp
                && a.player.is_none()
            {
                a.read = true;
            }
        }
    }
}

/// 绝大部分回收项都没有别名。只有最后一屏还在引用该纹理时才交接所有权。
pub(super) fn release(image: Image, cx: &mut App) {
    if Arc::strong_count(&image) > 1 {
        for e in state(cx).sessions.values_mut() {
            if let Some(frame) = e.picture_mut().and_then(|p| p.presented.as_mut())
                && frame.draws.iter().any(|d| d.image.id == image.id)
            {
                frame.retired.push(image);
                return;
            }
        }
    }
    cx.drop_image(image, None);
}

pub(in crate::picture) fn forget_frame(id: TabId, cx: &mut App) {
    if let Some(frame) = pic_mut(cx, id).presented.take() {
        for image in frame.retired {
            cx.drop_image(image, None);
        }
    }
}

pub(in crate::picture) fn present(
    id: TabId,
    layout: Vec<(PathBuf, Rect)>,
    waiting: bool,
    area: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut App,
) {
    if waiting {
        let p = pic_mut(cx, id);
        if p.can_hold(w.scale_factor())
            && let Some(frame) = &mut p.presented
        {
            frame.offset = area.center() - frame.area.center();
            frame.replay(area, w);
            #[cfg(feature = "smoke")]
            if let Some(test) = &mut p.strip_test {
                test.held += 1;
            }
        }
        return;
    }
    let p = pic_mut(cx, id);
    let now = Instant::now();
    let mut frame = p.presented.take().unwrap_or_else(|| {
        Box::new(PresentedSpread {
            files: p.files.clone(),
            index: p.index,
            double: p.paired(p.index),
            rtl: p.right_to_left(),
            area,
            dpi: w.scale_factor(),
            offset: Point::default(),
            hits: Vec::new(),
            draws: Vec::new(),
            retired: Vec::new(),
            readable_since: None,
        })
    });
    if !frame.matches(p) {
        frame.readable_since = None;
        frame.files = p.files.clone();
        frame.index = p.index;
        frame.double = p.paired(p.index);
        frame.rtl = p.right_to_left();
    }
    frame.area = area;
    frame.offset = Point::default();
    frame.dpi = w.scale_factor();
    frame.hits.clear();
    frame.draws.clear();
    for image in frame.retired.drain(..) {
        cx.drop_image(image, None);
    }
    let mut formal = true;
    #[cfg(feature = "smoke")]
    let mut mid = false;
    for (order, (path, rect)) in layout.into_iter().enumerate() {
        let p = pic(cx, id);
        let a = &p.assets[&path];
        // 正式预览必须覆盖实际物理投影，缺口只认本级可见块，不把父块回退算已读。
        formal &= a.preview.is_some();
        // 以跨页较低档为准；一边正式、一边 Mid 只算一次 Mid。
        #[cfg(feature = "smoke")]
        {
            mid |= a.preview.is_none() && a.main_draft().is_some();
        }
        let slot = if p.visible().len() == 2 && p.visible()[0] == p.visible()[1] {
            if frame.rtl { 1 - order } else { order }
        } else {
            usize::from(path != p.path)
        };
        paint(id, &path, rect, area, Some(&mut frame.draws), w, cx);
        let a = &pic(cx, id).assets[&path];
        let rotation = affine::Rotation::new(pic(cx, id).free_angle_deg);
        let source = rotation.source(
            rect,
            a.display().size.map(|(w, h)| (w as f64, h as f64)).unwrap(),
        );
        formal &= a.display().covers(source, area, w.scale_factor(), rotation);
        frame.hits.push(Hit {
            index: frame.index + slot,
            plan: a.plan,
            stamp: a.file_stamp,
            color: a.color.clone(),
            remote_frame: a
                .preview
                .as_ref()
                .filter(|_| pic(cx, id).is_remote(&path))
                .map(|(_, image)| image.clone()),
            bounds: rect.bounds(area.origin),
            source: source.bounds(area.origin),
            rotation,
            path,
        });
    }
    if formal && !frame.hits.is_empty() {
        frame.readable_since.get_or_insert(now);
    } else {
        frame.readable_since = None;
    }
    let p = pic_mut(cx, id);
    #[cfg(feature = "smoke")]
    if let Some(test) = &mut p.strip_test
        && test.history.last() != Some(&p.index)
    {
        test.history.push(p.index);
    }
    #[cfg(feature = "smoke")]
    if let Some(stats) = &p.strip_stats
        && !frame.draws.is_empty()
    {
        stats.borrow_mut().commit(p.index, mid, formal);
    }
    // 候场重播已在上方返回。只在整组有画面后兑现一次，错误卡和空帧不算。
    let hint =
        !frame.draws.is_empty() && frame.hits.len() == p.visible().len() && p.boundary.commit(now);
    p.presented = Some(frame);
    // 冷图在手动翻页后可能晚于页码强调结束才解码完，再借一帧给幻灯片
    // 从真正上屏时重新排期；不要依赖其它控件恰好在动画。
    let restart_slides = p.turns.preparing() && p.slides.playing;
    let next_strip = p.strip.as_mut().is_some_and(|s| s.presented(p.index));
    if p.turns.presented(p.index) || restart_slides || next_strip || hint {
        w.request_animation_frame();
    }
}

pub(super) fn record(
    w: &mut Window,
    list: &mut Option<&mut Vec<Draw>>,
    target: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    image: &Image,
    projection: Projection,
) {
    if let Some(list) = list {
        let op = Draw {
            image: image.clone(),
            target,
            clip,
            projection,
        };
        op.paint(w, Point::default());
        list.push(op);
    } else {
        draw(
            w,
            target,
            image,
            projection
                .rotation
                .options(projection.center, w.scale_factor(), projection.sampling),
        );
    }
}
