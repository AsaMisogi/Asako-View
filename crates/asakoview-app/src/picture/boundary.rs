//! 首尾提示属于发起翻图的画布，不进入全窗 Toast，也不在异步解码前计时。
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edge {
    First,
    Last,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) enum BoundaryHint {
    #[default]
    Off,
    Pending(Edge),
    Showing(Edge, Instant),
}

impl BoundaryHint {
    /// 只记录这次用户操作的落点。单图、首尾同屏、原地跳转都不是新边界。
    pub(crate) fn request(
        enabled: bool,
        from: usize,
        index: usize,
        visible: usize,
        total: usize,
    ) -> Self {
        if !enabled || from == index || visible >= total {
            return Self::Off;
        }
        if index == 0 {
            Self::Pending(Edge::First)
        } else if index + visible == total {
            Self::Pending(Edge::Last)
        } else {
            Self::Off
        }
    }

    pub(crate) fn commit(&mut self, now: Instant) -> bool {
        if let Self::Pending(edge) = *self {
            *self = Self::Showing(edge, now);
            return true;
        }
        false
    }

    // 静止阶段只安排一次唤醒；最后 200ms 借合成帧淡出。减弱动效时直接到期撤掉。
    pub(crate) fn display(
        self,
        now: Instant,
        reduced: bool,
        w: &Window,
    ) -> (Option<Div>, Option<Instant>) {
        let Self::Showing(edge, start) = self else {
            return (None, None);
        };
        let end = start + Duration::from_secs(1);
        if now >= end {
            return (None, None);
        }
        let fade = if reduced {
            end
        } else {
            end - Duration::from_millis(200)
        };
        let alpha = if now >= fade {
            w.request_animation_frame();
            let x = (end - now).as_secs_f32() / 0.2;
            x * x * (3. - 2. * x)
        } else {
            1.
        };
        let label = match edge {
            Edge::First => tr("已到第一张"),
            Edge::Last => tr("已到最后一张"),
        };
        // 纯装饰子树：不注册命中区、不遮挡下层手势，也不跨出分栏裁剪范围。
        let pill = row()
            .absolute()
            .top(gpui::relative(0.10))
            .w_full()
            .justify_center()
            .opacity(alpha)
            .child(
                div()
                    .rounded_full()
                    .px(px(14.))
                    .py(px(6.))
                    .border_1()
                    .border_color(rgba(0xffffff36))
                    .bg(rgba(0x101821cf))
                    .text_color(rgb(0xffffff))
                    .text_size(ui_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(label),
            );
        (Some(pill), (now < fade).then_some(fade))
    }
}

/// 画布和文档灯箱都按标签持有这个一次性任务；换图或关灯箱即可取消。
pub(crate) type PictureWake = (Instant, gpui::Task<()>);
pub(crate) fn wake_task(at: Instant, cx: &mut Cx) -> PictureWake {
    (
        at,
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use BoundaryHint::*;
    use Edge::*;

    #[test]
    fn only_new_visible_edges_commit_once() {
        let now = Instant::now();
        let mut hint = BoundaryHint::request(true, 2, 0, 1, 4);
        assert_eq!(hint, Pending(First));
        assert!(hint.commit(now));
        assert!(!hint.commit(now + Duration::from_millis(700)));
        assert_eq!(hint, Showing(First, now));
        hint = BoundaryHint::request(true, 0, 1, 1, 4);
        assert_eq!(hint, Off);
        assert!(!hint.commit(now));
        assert_eq!(BoundaryHint::request(true, 0, 3, 1, 4), Pending(Last));
        assert_eq!(BoundaryHint::request(true, 0, 2, 2, 4), Pending(Last));
        assert_eq!(BoundaryHint::request(true, 1, 0, 2, 2), Off);
        assert_eq!(BoundaryHint::request(true, 0, 0, 1, 1), Off);
        assert_eq!(BoundaryHint::request(true, 3, 3, 1, 4), Off);
        assert_eq!(BoundaryHint::request(false, 2, 0, 1, 4), Off);
    }
}
