use super::*;

#[derive(Default)]
pub(super) struct Gesture {
    eligible: bool,
    press: Option<(TabId, Point<Pixels>)>,
    pending: Option<gpui::Task<()>>,
}
pub(in crate::window) fn multi_click_window() -> Duration {
    #[cfg(windows)]
    {
        // 与系统双击窗口一致，不假设用户使用 500 ms 默认值。
        Duration::from_millis(unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime()
        } as u64)
    }
    #[cfg(not(windows))]
    Duration::from_millis(500)
}
impl Gesture {
    fn travel(&mut self, p: Point<Pixels>) {
        // 一旦越界即作废，不能拖回起点“还原”为单击。
        if self.press.is_some_and(|(_, start)| {
            let d = p - start;
            f32::from(d.x).hypot(f32::from(d.y)) > 4.
        }) {
            self.press = None;
        }
    }
}
impl WorkspaceWindow {
    pub(crate) fn cancel_reading_click(&mut self) {
        self.reading_bars.gesture = Default::default();
    }
    pub(in crate::window) fn cancel_previous_reader(&mut self) {
        // 跨栏首击：丢弃旧签的按压和延迟任务，保留本次捕获的资格给新栏正文确认。
        let gesture = &mut self.reading_bars.gesture;
        gesture.press = None;
        gesture.pending = None;
    }
    fn accepts_click(&self) -> bool {
        self.app_fullscreen()
            && self.modal == Modal::None
            && !self.space
            && self.brush.is_none()
            && self.closing.is_none()
            && !self.opening.visible()
            && self.dismissed_press.get().is_none()
    }
    // 全窗捕获只负责否决：即使首击在按下阶段关掉弹窗，也不能穿透到正文。
    pub(crate) fn capture_reading_press(&mut self, e: &MouseDownEvent, cx: &App) {
        self.cancel_reading_click();
        self.reading_bars.gesture.eligible = self.accepts_click()
            && self.drag.is_none()
            && e.button == MouseButton::Left
            && e.click_count == 1
            && !e.modifiers.modified()
            && !self
                .nav
                .reading()
                .and_then(|id| tab(cx, id).text())
                .is_some_and(|s| s.reading.has_popover());
    }
    pub(crate) fn reading_press(&mut self, id: TabId, e: &MouseDownEvent, cx: &App) {
        if self.reading_bars.gesture.eligible
            && self.nav.reading() == Some(id)
            && self.accepts_click()
            && self.reader_tools(id, cx)
            && self.drag.is_none()
        {
            self.reading_bars.gesture.press = Some((id, e.position));
        }
    }
    pub(crate) fn reading_move(&mut self, e: &gpui::MouseMoveEvent) {
        if e.modifiers.modified() {
            self.cancel_reading_click();
        } else if e.pressed_button.is_some() {
            self.reading_bars.gesture.travel(e.position);
        }
    }
    pub(crate) fn reading_release(&mut self, e: &gpui::MouseUpEvent, cx: &mut Context<Self>) {
        self.reading_bars.gesture.travel(e.position);
        let Some((id, _)) = self.reading_bars.gesture.press.take() else {
            return;
        };
        if !self.accepts_click()
            || self.nav.reading() != Some(id)
            || e.button != MouseButton::Left
            || e.modifiers.modified()
            || !self.reader_tools(id, cx)
        {
            return;
        }
        // 画布双击放大、文字双/三击选择共用可取消任务。下一次按下就 drop，
        // 不等第二次松手；切签、退出全屏、滚动和捏合也会撤销。
        let delay = multi_click_window();
        self.reading_bars.gesture.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |v, cx| {
                if v.accepts_click()
                    && v.nav.reading() == Some(id)
                    && v.drag.is_none()
                    && v.reader_tools(id, cx)
                    && !app(cx).blocked()
                {
                    v.toggle_reading_tools(cx);
                }
            });
        }));
    }
}
#[test]
fn returning_to_origin_does_not_restore_click() {
    let start = point(px(35.), px(24.));
    let mut g = Gesture {
        press: Some((5, start)),
        ..Default::default()
    };
    g.travel(start + point(px(1.), px(2.)));
    assert!(g.press.is_some());
    g.travel(start + point(px(4.), px(4.)));
    g.travel(start);
    assert!(g.press.is_none());
}
