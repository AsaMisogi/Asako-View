//! --smoke-strip：入口把传入的图片按顺序复制到独立目录。用真实拖条、场景和解码器
//! 正向再反向扫过样本，不以文件里是否有缩略图、也不以某台机器的帧率作为正确性条件。
use super::*;
use anyhow::ensure;

pub(crate) fn run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let root = cx.entity();
    let handle = w.window_handle();
    let start = Instant::now();
    cx.spawn(async move |_, cx| {
        let mut double = false;
        let mut step = 0usize;
        let mut hits = 0;
        let mut since = start;
        let mut released: Option<Instant> = None;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(14))
                .await;
            let result = handle.update(cx, |_, w, cx| -> anyhow::Result<bool> {
                ensure!(start.elapsed().as_secs() < 90, "拖条测试超时，步数 {step}");
                draw(w, cx);
                let Some(id) = root.read(cx).nav.reading() else {
                    return Ok(false);
                };
                let p = tab(cx, id).picture().unwrap();
                ensure!(!p.failed(), "图片解码失败");
                let n = p.files.len();
                let (shown, ready) = p.strip_frame();
                let screen = w.viewport_size();
                let pos = |i: usize| {
                    let fraction = i as f32 / (n - 1) as f32;
                    point(
                        px(18.) + (screen.width - px(36.)) * fraction,
                        screen.height - px(46.),
                    )
                };
                if let Some(at) = released {
                    ensure!(p.index == 3, "抬起位置丢失");
                    if !ready {
                        return Ok(false);
                    }
                    let mode = if double { "双页" } else { "单页" };
                    let ms = at.duration_since(since).as_secs_f64() * 1000.;
                    let settle = at.elapsed().as_secs_f64() * 1000.;
                    println!(
                        "{mode}：拖动 {step} 次，下一次移动前画面命中 {hits} 次，\
                         用时 {ms:.1} ms，松手到原图就绪 {settle:.1} ms"
                    );
                    if double {
                        return Ok(true);
                    }
                    root.update(cx, |v, cx| {
                        v.act(Cmd::Layout(PageLayoutMode::Double), w, cx);
                        v.act(Cmd::Jump(0), w, cx);
                    });
                    double = true;
                    step = 0;
                    hits = 0;
                    released = None;
                    return Ok(false);
                }
                if step == 0 {
                    if n < 8 || !ready || p.smoke_state().1 != double {
                        return Ok(false);
                    }
                    press(w, cx, pos(0), MouseButton::Left, 1);
                    ensure!(
                        matches!(
                            root.read(cx).drag,
                            Some(Drag::Picture(picture::Grab::Strip(..)))
                        ),
                        "未命中进度条"
                    );
                    since = Instant::now();
                } else {
                    hits += usize::from(shown);
                }
                if step == 2 * (n - 1) {
                    // 最后一笔与鼠标移动停在不同位置，迟到的候场结果不得覆盖松手目标。
                    release(w, cx, pos(3), 1);
                    released = Some(Instant::now());
                } else {
                    step += 1;
                    let i = (n - 1) - step.abs_diff(n - 1);
                    drag_tab(w, cx, pos(i));
                    ensure!(
                        tab(cx, id).picture().unwrap().index == i,
                        "拖条目标错位：{i}"
                    );
                }
                draw(w, cx);
                Ok(false)
            });
            match result {
                Ok(Ok(false)) => continue,
                Ok(Ok(true)) => ok.set(true),
                Err(e) | Ok(Err(e)) => eprintln!("拖条冒烟失败：{e:#}"),
            }
            cx.update(|cx| cx.quit());
            break;
        }
    })
    .detach();
}
