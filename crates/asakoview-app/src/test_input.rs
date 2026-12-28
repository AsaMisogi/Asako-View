//! 原生窗口单测和冒烟场景共用真实键鼠事件派发，不依赖场景文档、探针或沙盒。
use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

pub(crate) fn shortcut(w: &mut Window, cx: &mut App, key: &'static str) {
    w.dispatch_event(
        PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
}
pub(crate) fn press(
    w: &mut Window,
    cx: &mut App,
    position: Point<Pixels>,
    button: MouseButton,
    click_count: usize,
) {
    w.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button,
            click_count,
            ..Default::default()
        }),
        cx,
    );
}
pub(crate) fn release(w: &mut Window, cx: &mut App, position: Point<Pixels>, click_count: usize) {
    w.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        }),
        cx,
    );
}
/// 通过真实 prepaint 热区派发按下与抬起，不能用直接调用命令替代菜单命中测试。
pub(crate) fn click(w: &mut Window, cx: &mut App, p: Point<Pixels>) {
    press(w, cx, p, MouseButton::Left, 1);
    release(w, cx, p, 1);
}
pub(crate) fn hover(w: &mut Window, cx: &mut App, position: Point<Pixels>) {
    w.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            ..Default::default()
        }),
        cx,
    );
}
pub(crate) fn draw(w: &mut Window, cx: &mut App) {
    w.refresh();
    w.draw(cx).clear(cx);
}
