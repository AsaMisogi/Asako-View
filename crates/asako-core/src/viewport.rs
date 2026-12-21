//! 连续滚动的虚拟布局。累加逻辑高度而非缩放后的像素，避免滚轮每跳一次重建整本书。
use crate::{PageMetrics, TextRect};
use std::ops::Range;

pub const MIN_ZOOM: f64 = 0.1;
pub const MAX_ZOOM: f64 = 64.0;

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub fn size(self, p: PageMetrics) -> PageMetrics {
        match self {
            Self::R90 | Self::R270 => PageMetrics {
                width: p.height,
                height: p.width,
            },
            _ => p,
        }
    }
    /// 将原页上的字框和搜索框送入顺时针旋转后的显示页。
    pub fn rect(self, r: TextRect, p: PageMetrics) -> TextRect {
        let TextRect {
            x,
            y,
            width: w,
            height: h,
        } = r;
        let (x, y, width, height) = match self {
            Self::R0 => (x, y, w, h),
            Self::R90 => (p.height - y - h, x, h, w),
            Self::R180 => (p.width - x - w, p.height - y - h, w, h),
            Self::R270 => (y, p.width - x - w, h, w),
        };
        TextRect {
            x,
            y,
            width,
            height,
        }
    }
}

pub struct ContinuousLayout {
    pages: Vec<PageMetrics>,
    rotations: Vec<Rotation>,
    prefix: Vec<f64>,
    width: f64,
    gap: f64,
}
impl ContinuousLayout {
    pub(crate) fn len(&self) -> usize {
        self.pages.len()
    }
    pub fn new(pages: &[PageMetrics], gap: f64) -> Self {
        let mut layout = Self {
            pages: pages.to_vec(),
            rotations: vec![Rotation::R0; pages.len()],
            prefix: Vec::with_capacity(pages.len() + 1),
            width: 0.,
            gap: gap.max(0.),
        };
        layout.rebuild();
        layout
    }
    fn rebuild(&mut self) {
        self.prefix.clear();
        self.prefix.push(0.);
        self.width = 0.;
        for i in 0..self.pages.len() {
            let p = self.size(i);
            self.width = self.width.max(p.width);
            self.prefix.push(self.prefix[i] + p.height);
        }
    }
    pub fn set_rotation(&mut self, page: usize, rotation: Rotation) {
        if self.rotations[page] != rotation {
            self.rotations[page] = rotation;
            self.rebuild();
        }
    }
    pub fn rotation(&self, page: usize) -> Rotation {
        self.rotations[page]
    }
    /// 整本旋转只重建一次前缀和，不能逐页调用 set_rotation 退化为平方复杂度。
    pub fn rotate_all(&mut self, rotation: Rotation) {
        self.rotations.fill(rotation);
        self.rebuild();
    }
    pub fn set_gap(&mut self, gap: f64) {
        self.gap = gap.max(0.);
    }
    pub fn size(&self, i: usize) -> PageMetrics {
        self.rotations[i].size(self.pages[i])
    }
    fn top(&self, i: usize, z: f64) -> f64 {
        self.prefix[i] * z + i as f64 * self.gap
    }
    pub fn bounds(&self, zoom: f64) -> PageMetrics {
        let n = self.pages.len();
        PageMetrics {
            width: self.width * zoom,
            height: self.prefix[n] * zoom + n.saturating_sub(1) as f64 * self.gap,
        }
    }
    pub fn page_rect(&self, i: usize, z: f64) -> TextRect {
        let p = self.size(i);
        TextRect {
            x: (self.width - p.width) * z / 2.,
            y: self.top(i, z),
            width: p.width * z,
            height: p.height * z,
        }
    }
    // 固定像素的页间距依赖页序号，因此二分判断需要同时拿到索引。
    fn partition(&self, before: impl Fn(usize) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.pages.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if before(mid) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
    // 以页底二分；恰好落在拼缝上时，只归下一页。
    fn first_after(&self, y: f64, z: f64) -> usize {
        self.partition(|i| self.prefix[i + 1] * z + i as f64 * self.gap <= y)
    }
    pub fn visible(&self, y: f64, height: f64, z: f64) -> Range<usize> {
        let first = self.first_after(y, z);
        if height <= 0. {
            return first..first;
        }
        let end = self.partition(|i| self.top(i, z) < y + height);
        first..end
    }
    // 光标落在页间空隙时保留它到下一页的像素距离，不把装订间距随书页放大。
    fn rescale_y(&self, y: f64, old: f64, new: f64) -> f64 {
        let i = self.first_after(y, old);
        if i == self.pages.len() {
            return self.bounds(new).height + (y - self.bounds(old).height);
        }
        let dy = y - self.top(i, old);
        self.top(i, new) + if dy < 0. { dy } else { dy * new / old }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewportState {
    zoom: f64,
    /// 文档中与视口左上角重合的位置。允许负值，便于居中和光标锚定，边缘弹性由 UI 决定。
    pub scroll_x: f64,
    pub scroll_y: f64,
}
impl Default for ViewportState {
    fn default() -> Self {
        Self {
            zoom: 1.,
            scroll_x: 0.,
            scroll_y: 0.,
        }
    }
}
impl ViewportState {
    pub fn zoom(&self) -> f64 {
        self.zoom
    }
    pub fn zoom_at(&mut self, layout: &ContinuousLayout, cursor: (f64, f64), requested: f64) {
        if requested.is_nan() {
            return;
        }
        let next = requested.clamp(MIN_ZOOM, MAX_ZOOM);
        if self.zoom == next {
            return;
        }
        let (x, y) = cursor;
        self.scroll_x = (self.scroll_x + x) * next / self.zoom - x;
        self.scroll_y = layout.rescale_y(self.scroll_y + y, self.zoom, next) - y;
        self.zoom = next;
    }
    /// 输入为 GPUI 的逻辑像素增量（正 y 表示向上）。指数缩放使正、反向操作互为逆变换。
    pub fn wheel(
        &mut self,
        layout: &ContinuousLayout,
        cursor: (f64, f64),
        delta: (f64, f64),
        ctrl: bool,
        shift: bool,
        swap_wheel_zoom: bool,
    ) {
        let (dx, dy) = delta;
        if shift {
            self.scroll_x -= if dx == 0. { dy } else { dx };
        } else if ctrl ^ swap_wheel_zoom {
            self.zoom_at(layout, cursor, self.zoom * 2f64.powf(dy / 360.));
        } else {
            self.scroll_x -= dx;
            self.scroll_y -= dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAGE: PageMetrics = PageMetrics {
        width: 600.,
        height: 800.,
    };
    #[test]
    fn seams_cards_and_rotation() {
        let mut l = ContinuousLayout::new(&[PAGE; 3], 0.);
        assert_eq!(l.visible(800., 800., 1.), 1..2);
        assert_eq!(l.visible(-30., 30., 1.), 0..0);
        assert_eq!(l.visible(2400., 10., 1.), 3..3);
        l.set_gap(12.);
        assert_eq!(l.visible(1600., 12., 2.), 1..1);
        assert_eq!(l.visible(1599., 14., 2.), 0..2);
        for (r, h) in [
            (Rotation::R90, 600.),
            (Rotation::R180, 800.),
            (Rotation::R270, 600.),
            (Rotation::R0, 800.),
        ] {
            l.set_rotation(1, r);
            assert_eq!(l.page_rect(2, 1.).y, 824. + h);
        }
        assert!(
            ContinuousLayout::new(&[], 5.)
                .visible(0., 10., 1.)
                .is_empty()
        );
    }
    #[test]
    fn extreme_anchor_with_fixed_gaps() {
        let l = ContinuousLayout::new(&[PAGE; 700], 11.);
        let mut v = ViewportState {
            scroll_y: 650. * 811. + 0.75,
            scroll_x: 23.3,
            ..Default::default()
        };
        for z in [90., 0.01, 1.7777, 64., 1.] {
            v.zoom_at(&l, (175.25, 233.5), z);
            assert_eq!(v.zoom(), z.clamp(0.1, 64.));
            let y = (v.scroll_y + 233.5 - l.page_rect(650, v.zoom()).y) / v.zoom();
            assert!((y - 234.25).abs() < 1e-8);
            assert!(((v.scroll_x + 175.25) / v.zoom() - 198.55).abs() < 1e-10);
        }
    }
    #[test]
    fn wheel_contract() {
        let l = ContinuousLayout::new(&[PAGE], 0.);
        let mut v = ViewportState::default();
        for swap in [false, true] {
            let z = v.zoom();
            v.wheel(&l, (0., 0.), (0., 360.), !swap, false, swap);
            assert_eq!(v.zoom(), z * 2.);
            v.wheel(&l, (0., 0.), (0., -50.), swap, false, swap);
            assert_eq!(v.scroll_y, 50.);
            v.scroll_y = 0.;
        }
        v.wheel(&l, (0., 0.), (0., -10.), false, true, false);
        assert_eq!(v.scroll_x, 10.);
    }
}
