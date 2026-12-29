//! 橡皮只在松手时对编辑配方做几何命中，不读原图颜色，不为笔迹另建位图。
//! 点击取最上面一笔，拖动取划过的各笔；两种操作都可以一次撤销。
use super::*;
use crate::ink::touches;

type XY = (f64, f64);

impl Editor {
    pub(super) fn eraser_radius(&self) -> f32 {
        [4., 8., 14.][self.weight]
    }

    pub(super) fn erase(&self, path: &[Pos]) -> Option<Step> {
        let frame = self.stage.frame.size;
        let removed = hits(
            &self.history.ops,
            self.preview.as_ref()?.original.dimensions(),
            (f32::from(frame.width), f32::from(frame.height)),
            path,
            self.eraser_radius(),
        );
        (!removed.is_empty()).then_some(Step::Erase(removed))
    }
}

fn hits(ops: &[Op], mut size: Dimensions, frame: Pos, path: &[Pos], radius: f32) -> Vec<usize> {
    // 缩放后按屏幕逻辑像素命中。用完整线段而非鼠标事件采样点，快速横扫也不会漏笔。
    let screen = |p: Pos| ((frame.0 * p.0) as f64, (frame.1 * p.1) as f64);
    let sweep: Vec<_> = path.iter().copied().map(screen).collect();
    let mut result = vec![];
    let mut space = text::Space::new(size, ops);
    for (i, op) in ops.iter().enumerate() {
        let width = match op {
            Op::Stroke(_, _, w)
            | Op::Arrow(_, _, w)
            | Op::Rectangle(_, _, w)
            | Op::Ellipse(_, _, w) => *w,
            Op::Crop(_)
            | Op::Clockwise
            | Op::CounterClockwise
            | Op::FlipHorizontal
            | Op::FlipVertical => {
                // 相邻笔画共用变换；只有画面坐标系变化时才重算，沿用文字框的裁剪像素取整。
                size = op.output_size(size);
                space = text::Space::new(size, &ops[i + 1..]);
                continue;
            }
            _ => continue,
        };
        let project = |p| screen(space.project(p));
        let (x, y) = project((0., 0.));
        let (u, v) = project((1., 0.));
        let width = (width * size.0.min(size.1) as f32).max(1.) as f64 * (u - x).hypot(v - y)
            / size.0 as f64;
        let hit = |a: XY, b: XY| {
            // 避免点到裁剪边缘时顺带擦掉已完全裁出画面的笔段。
            let half = width * 0.5;
            if a.0.max(b.0) < -half
                || a.1.max(b.1) < -half
                || a.0.min(b.0) > frame.0 as f64 + half
                || a.1.min(b.1) > frame.1 as f64 + half
            {
                return false;
            }
            let r = half + radius as f64;
            match sweep.as_slice() {
                [p] => touches(*p, *p, a, b, r),
                _ => sweep.windows(2).any(|s| touches(s[0], s[1], a, b, r)),
            }
        };
        let matched = match op {
            Op::Stroke(points, ..) => match points.as_slice() {
                [p] => hit(project(*p), project(*p)),
                _ => points.windows(2).any(|s| hit(project(s[0]), project(s[1]))),
            },
            Op::Arrow([a, b], ..) => {
                let (a, b) = (project(*a), project(*b));
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                // 与编辑引擎的箭头两翼保持同一比例。
                let k = (5. * width / dx.hypot(dy)).min(0.45);
                hit(a, b)
                    || [-0.55, 0.55]
                        .into_iter()
                        .any(|s| hit(b, (b.0 - k * (dx + s * dy), b.1 - k * (dy - s * dx))))
            }
            Op::Rectangle([a, b], ..) => {
                let (a, b) = (project(*a), project(*b));
                let (c, d) = ((a.0, b.1), (b.0, a.1));
                hit(a, c) || hit(c, b) || hit(b, d) || hit(d, a)
            }
            Op::Ellipse([a, b], ..) => {
                let ((x, y), (u, v)) = (project(*a), project(*b));
                let (rx, ry) = ((u - x) * 0.5, (v - y) * 0.5);
                // 只命中轮廓，不把椭圆内部当成填充。随显示半径加密，普通照片的弦高误差小于半像素。
                let n = (std::f64::consts::PI * rx.abs().max(ry.abs()).sqrt())
                    .ceil()
                    .clamp(16., 512.) as usize;
                let mut prev = (u, y + ry);
                (1..=n).any(|j| {
                    let (sin, cos) = (std::f64::consts::TAU * j as f64 / n as f64).sin_cos();
                    let next = (x + rx + rx * cos, y + ry + ry * sin);
                    hit(std::mem::replace(&mut prev, next), next)
                })
            }
            _ => false,
        };
        if matched {
            if sweep.len() == 1 {
                result.clear();
            }
            result.push(i);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn erase_edges_not_interiors_text_or_masks() {
        let rect = [(0.2, 0.2), (0.8, 0.8)];
        let ops = [
            Op::Rectangle(rect, 0, 0.01),
            Op::Ellipse(rect, 0, 0.01),
            Op::Mosaic(rect, 0.03),
            Op::Text((0.5, 0.5), "注释".into(), 0, 0.1),
            Op::Gaussian(rect, 0.015),
            Op::Border(0, 0.1),
        ];
        let at = |path: &[Pos]| hits(&ops, (500, 300), (1000., 600.), path, 4.);
        assert!(at(&[(0.5, 0.5)]).is_empty());
        assert_eq!(at(&[(0.2, 0.2)]), [0]);
        assert_eq!(at(&[(0.2, 0.5)]), [1]);
        assert_eq!(at(&[(0.1, 0.5), (0.9, 0.5)]), [0, 1]);
    }

    #[test]
    fn erase_transformed_strokes_and_arrow_wings() {
        let ops = [
            Op::Stroke(vec![(0.375, 0.25)], 0, 0.01),
            Op::Crop([(0.25, 0.), (0.75, 1.)]),
            Op::Clockwise,
            Op::FlipVertical,
            Op::Arrow([(0.1, 0.5), (0.9, 0.5)], 0, 0.04),
        ];
        let at = |p| hits(&ops, (800, 600), (600., 400.), &[p], 4.);
        assert_eq!(at((0.75, 0.75)), [0]);
        assert!(at((0.375, 0.25)).is_empty());
        assert_eq!(at((0.77, 0.61)), [4]);
    }
}
