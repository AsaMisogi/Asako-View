//! 使用真实窗口测试命中区域和键盘编辑。全部操作限于测试文件，不写系统剪贴板。
use super::*;
use anyhow::{Result, ensure};
use std::cell::RefCell;

#[test]
#[ignore = "使用独立 GPUI 消息循环"]
fn workbook_grid_roundtrip() -> Result<()> {
    crate::window::native_tests::run(exercise)
}

async fn exercise(
    window: gpui::WindowHandle<WorkspaceWindow>,
    cx: &mut gpui::AsyncApp,
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("销售台账.xlsx");
    let (book, text) = asakoview_office::OfficeFile::blank(true)?;
    let mut b = TextBuffer::new(&text);
    let clip = "品名\t系列\t仓库\t数量\t单价\t金额\t状态\t经办人\r\n青瓷\t春山\t杭州\t23\t19\t=D2*E2\t已发货\t陈一\r\n茶杯\t竹影\t南京\t16\t26\t=D3*E3\t待出库\t许宁\r\n果盘\t清溪\t长沙\t8\t42\t=D4*E4\t待出库\t何晓";
    let change = office::grid_change(&book, &b, 0..0, clip).unwrap();
    b.replace(change.range, &change.text);
    book.save(&path, b.text())?;
    let file = Rc::new(RefCell::new(TextFile::load(Some(path.clone()))?));
    let (id, wh) = window.update(cx, |v, w, cx| {
        w.resize(size(px(1120.), px(740.)));
        v.add_text(file.clone(), true, false, None, w, cx);
        w.focus(&v.focus, cx);
        (v.nav.reading().unwrap(), w.window_handle())
    })?;
    cx.background_executor()
        .timer(Duration::from_millis(120))
        .await;
    let original = b.text().to_owned();
    let (b, x, y) = wh.update(cx, |_, w, cx| {
        test_input::draw(w, cx);
        let s = tab(cx, id).text().unwrap();
        let b = s.flow.list.viewport_bounds();
        // 等比适应窗口时可能保留半列，不能把剩余宽度平均摊进可见整列。
        let (_, em, _) = s.flow.metrics;
        let width = (em * 8.).max(110. * s.flow.zoom as f32);
        (
            b,
            px(width),
            s.flow.list.bounds_for_item(0).unwrap().size.height,
        )
    })?;
    let at = |j: f32, i: f32| point(b.left() + px(58.) + x * (j + 0.5), b.top() + y * (i + 0.5));
    let drag = |from, to, cx: &mut gpui::AsyncApp| {
        wh.update(cx, |_, w, cx| {
            test_input::press(w, cx, from, MouseButton::Left, 1);
            w.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: to,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            test_input::release(w, cx, to, 1);
            test_input::draw(w, cx);
        })
        .unwrap();
    };
    let key = |key: &'static str, cx: &mut gpui::AsyncApp| {
        wh.update(cx, |_, w, cx| {
            w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx);
            test_input::draw(w, cx);
        })
        .unwrap();
    };
    let selected = |cx: &mut gpui::AsyncApp| {
        window
            .update(cx, |_, _, cx| tab(cx, id).text().unwrap().selected())
            .unwrap()
    };
    drag(at(1., 1.), at(3., 2.), cx);
    ensure!(
        selected(cx) == "春山\t杭州\t23\n竹影\t南京\t16",
        "未选中 B2:D3: {:?}",
        selected(cx)
    );
    key("delete", cx);
    ensure!(
        file.borrow()
            .buf
            .line(1)
            .unwrap()
            .starts_with("青瓷\t\t\t\t19\t=D2*E2")
    );
    key("ctrl-z", cx);
    ensure!(file.borrow().buf.text() == original);
    let head = point(at(1., 0.).x, b.top() - px(12.));
    drag(head, head, cx);
    ensure!(selected(cx).starts_with("系列\n春山\n竹影\n清溪\n"));
    let number = point(b.left() + px(24.), at(0., 2.).y);
    drag(number, number, cx);
    ensure!(selected(cx).starts_with("茶杯\t竹影\t南京\t16\t26\t=D3*E3"));
    let rail = point(b.left() + px(72.), b.bottom() + px(8.));
    drag(rail, point(b.right() - px(2.), rail.y), cx);
    ensure!(
        window.update(cx, |_, _, cx| {
            let s = tab(cx, id).text().unwrap();
            let count = ((s.flow.metrics.0 - 58. + 0.01) / f32::from(x)).floor() as usize;
            s.first_col + count == 26
        })?,
        "滑轨未到末列"
    );
    key("ctrl-home", cx);
    key("right", cx);
    key("down", cx);
    key("shift-right", cx);
    ensure!(selected(cx) == "春山\t杭州");
    key("escape", cx);
    ensure!(selected(cx) == "杭州");
    key("left", cx);
    key("x", cx);
    ensure!(cx.update(|cx| tab(cx, id).text().unwrap().structured.draft.is_some()));
    key("escape", cx);
    ensure!(window.update(cx, |v, _, cx| v.nav.reading() == Some(id)
        && tab(cx, id).text().unwrap().structured.draft.is_none())?);
    key("tab", cx);
    key("ctrl-s", cx);
    let start = Instant::now();
    while file.borrow().saving {
        ensure!(start.elapsed() < Duration::from_secs(5), "工作表写盘超时");
        cx.background_executor()
            .timer(Duration::from_millis(15))
            .await;
    }
    let (_, saved) = asakoview_office::OfficeFile::load(&path)?;
    ensure!(
        saved
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("青瓷\tx\t杭州\t23\t19\t=D2*E2"),
        "重开后格值或邻格公式异常"
    );
    Ok(())
}
