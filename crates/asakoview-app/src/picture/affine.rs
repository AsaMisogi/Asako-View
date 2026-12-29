//! 相机只看旋转后的轴对齐外框。画图和拾取从同一个中心回推未旋转矩形，
//! 因而缩放锚点、小地图、双页等高与 F10 均可复用原来的相机算法。
use super::*;
use raster::Rect;
type XY = (f64, f64);

#[derive(Clone, Copy, Debug)]
pub(super) struct Rotation {
    sin: f64,
    cos: f64,
}
impl Rotation {
    pub fn new(deg: f32) -> Self {
        let (sin, cos) = match deg.rem_euclid(360.) {
            0. => (0., 1.),
            90. => (1., 0.),
            180. => (0., -1.),
            270. => (-1., 0.),
            a => (a as f64).to_radians().sin_cos(),
        };
        Self { sin, cos }
    }
    pub fn active(self) -> bool {
        self.cos != 1. || self.sin != 0.
    }
    pub fn extent(self, (w, h): XY) -> XY {
        let (s, c) = (self.sin.abs(), self.cos.abs());
        (w * c + h * s, w * s + h * c)
    }
    pub fn source(self, b: Rect, (iw, ih): XY) -> Rect {
        if !self.active() {
            return b;
        }
        let (bw, bh) = self.extent((iw, ih));
        let (w, h) = (iw * b.w / bw, ih * b.h / bh);
        Rect {
            x: b.x + (b.w - w) * 0.5,
            y: b.y + (b.h - h) * 0.5,
            w,
            h,
        }
    }
    pub fn inverse(self, (x, y): XY, (cx, cy): XY) -> XY {
        (
            cx + (x - cx) * self.cos + (y - cy) * self.sin,
            cy - (x - cx) * self.sin + (y - cy) * self.cos,
        )
    }
    /// 逆变换视口四角的最小外框。旋转矩形在两轴的半径是两个半边向量
    /// 投影绝对值之和，与逐角求极值等价；中心允许远在窗口外。
    pub fn viewport(self, r: Rect, (w, h): XY) -> Rect {
        let (x, y) = self.inverse((w * 0.5, h * 0.5), r.center());
        let (w, h) = self.extent((w, h));
        Rect {
            x: x - w * 0.5,
            y: y - h * 0.5,
            w,
            h,
        }
    }
    pub fn contains(self, b: Bounds<Pixels>, point: Point<Pixels>) -> bool {
        let c = b.center();
        let (x, y) = self.inverse(
            (
                f32::from(point.x - c.x) as f64,
                f32::from(point.y - c.y) as f64,
            ),
            (0., 0.),
        );
        x.abs() * 2. <= f32::from(b.size.width) as f64
            && y.abs() * 2. <= f32::from(b.size.height) as f64
    }
    pub fn options(
        self,
        center: Point<Pixels>,
        dpi: f32,
        sampling: gpui::ImageSamplingMode,
    ) -> gpui::ImagePaintOptions {
        // GPUI 接收物理像素矩阵。每一块使用同一页的旋心，而不是各自的小块中心。
        let (x, y) = (f32::from(center.x) * dpi, f32::from(center.y) * dpi);
        let (s, c) = (self.sin as f32, self.cos as f32);
        gpui::ImagePaintOptions {
            sampling,
            transformation: gpui::TransformationMatrix {
                rotation_scale: [[c, -s], [s, c]],
                translation: [x - x * c + y * s, y - x * s - y * c],
            },
        }
    }
}
impl Rect {
    pub(super) fn center(self) -> XY {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

#[test]
fn rotated_extent_and_inverse_hit() {
    assert_eq!(Rotation::new(-90.).extent((42., 13.)), (13., 42.));
    let rot = Rotation::new(45.);
    let (w, h) = rot.extent((80., 20.));
    assert!((w - 50. * 2f64.sqrt()).abs() < 1e-6 && (w - h).abs() < 1e-6);
    let b = rot
        .source(Rect { x: 0., y: 0., w, h }, (80., 20.))
        .bounds(Point::default());
    assert!(rot.contains(b, b.center() + point(px(25.), px(25.))));
    assert!(!rot.contains(b, b.center() + point(px(25.), px(-25.))));
    let v = rot.viewport(
        Rect {
            x: 20.,
            y: 0.,
            w: 20.,
            h: 40.,
        },
        (60., 40.),
    );
    assert!(v.x < 0. && v.y < 0. && v.w > 70. && v.h > 70.);
}
