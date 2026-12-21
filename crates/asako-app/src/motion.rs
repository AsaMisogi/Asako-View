//! 目标视口直接交给瓦片调度器；这里只移动采样点，不为过渡倍率重复光栅化。
use super::*;

const SETTLE: Duration = Duration::from_millis(96);
const TAU: f64 = 0.022;

pub struct Motion {
    from: ViewportState,
    began: Instant,
}
impl Motion {
    fn sample(
        &self,
        layout: &ContinuousLayout,
        target: &ViewportState,
        now: Instant,
    ) -> ViewportState {
        // 对指数阻尼按真实 dt 解析积分。相对起点计算等价于逐帧累乘 exp(-dt/τ)，
        // 不会积累误差；截尾归一化，慢帧越过终点也直接返回精确值。
        let dt = now.saturating_duration_since(self.began);
        if dt >= SETTLE {
            return target.clone();
        }
        let t = (-dt.as_secs_f64() / TAU).exp_m1() / (-SETTLE.as_secs_f64() / TAU).exp_m1();
        let a = &self.from;
        let lerp = |x: f64, y: f64| x + (y - x) * t;
        // 同一锚点下 scroll = 页内坐标 * zoom + 固定页缝 - cursor。
        // 三个量共用同一进度，故中间每一帧都在同一个字上。
        let mut v = a.clone();
        v.zoom_at(layout, (0., 0.), lerp(a.zoom(), target.zoom()));
        v.scroll_x = lerp(a.scroll_x, target.scroll_x);
        v.scroll_y = lerp(a.scroll_y, target.scroll_y);
        v
    }
}

impl DocumentSession {
    pub fn displayed(&self) -> ViewportState {
        self.displayed_at(Instant::now())
    }
    pub fn displayed_at(&self, now: Instant) -> ViewportState {
        self.motion.as_ref().map_or_else(
            || self.view.clone(),
            |m| m.sample(&self.layout, &self.view, now),
        )
    }
    pub fn frame(&mut self, now: Instant) -> ViewportState {
        if self
            .motion
            .as_ref()
            .is_some_and(|m| now.saturating_duration_since(m.began) >= SETTLE)
        {
            self.motion = None;
        }
        self.displayed_at(now)
    }
    pub fn animate_to(&mut self, mut from: ViewportState) {
        // 远距离跳页只在目的地附近收尾，不闪过中间数百页，也不向它们发请求。
        let distance = self.view.scroll_y - from.scroll_y;
        if from.zoom() == self.view.zoom() && distance.abs() > self.dimensions.1 * 2. {
            from.scroll_y = self.view.scroll_y - distance.signum() * self.dimensions.1 * 0.12;
            from.scroll_x = self.view.scroll_x;
        }
        self.transition(from, Instant::now());
    }
    pub fn transition(&mut self, from: ViewportState, began: Instant) {
        self.motion = (from != self.view).then_some(Motion { from, began });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_time_not_frame_count() {
        let layout = ContinuousLayout::new(
            &[PageMetrics {
                width: 590.,
                height: 800.,
            }; 50],
            11.,
        );
        let began = Instant::now();
        let mut from = ViewportState::default();
        from.scroll_x = 42.5;
        from.scroll_y = 811. * 40. + 11.25;
        let m = Motion {
            from: from.clone(),
            began,
        };
        let mut zoom = from.clone();
        let mut pan = from.clone();
        pan.scroll_y += 89.;
        let cursor = (145.5, 305.);
        zoom.zoom_at(&layout, cursor, 64.);
        for hz in [60, 120, 144, 160, 240] {
            let mut prev = from.scroll_y;
            for n in 1..=hz / 8 {
                let now = began + Duration::from_secs_f64(n as f64 / hz as f64);
                let v = m.sample(&layout, &zoom, now);
                let p = m.sample(&layout, &pan, now);
                assert!(((v.scroll_x + cursor.0) / v.zoom() - (42.5 + cursor.0)).abs() < 1e-9);
                let top = layout.page_rect(40, v.zoom()).y;
                assert!(
                    ((v.scroll_y + cursor.1 - top) / v.zoom() - (11.25 + cursor.1)).abs() < 1e-8
                );
                if now - began < SETTLE {
                    assert!(p.scroll_y > prev && p.scroll_y < pan.scroll_y);
                } else {
                    assert_eq!(v, zoom);
                    assert_eq!(p, pan);
                }
                prev = p.scroll_y;
            }
        }
        let mid = began + Duration::from_millis(28);
        let visible = m.sample(&layout, &pan, mid);
        let reverse = Motion {
            from: visible.clone(),
            began: mid,
        };
        assert_eq!(reverse.sample(&layout, &from, mid), visible);
        assert_eq!(reverse.sample(&layout, &from, mid + SETTLE), from);
    }
}
