//! --smoke-strip：入口把传入的图片按顺序复制到独立目录。用真实拖条、场景和解码器
//! 正向再反向扫过样本，不以文件里是否有缩略图、也不以某台机器的帧率作为正确性条件。
use super::*;
use anyhow::ensure;

/// 只在隔离冒烟会话分配；以画布提交而非逻辑 index 和后台解码完成为准。
#[derive(Default)]
pub(crate) struct Metrics {
    pub history: Vec<usize>,
    pub requests: usize,
    pub probes: usize,
    pub held: usize,
    pub mid: usize,
    pub read_hits: usize,
}
pub(crate) fn run(w: &mut Window, cx: &mut Context<WorkspaceWindow>, ok: Rc<Cell<bool>>) {
    let root = cx.entity();
    let handle = w.window_handle();
    let start = Instant::now();
    cx.spawn(async move |_, cx| {
        let mut double = false;
        let mut step = 0usize;
        let mut phase = 0;
        let mut before = (0, 0);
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
                let Some(g) = root.read(cx).tracks.geometry(0) else {
                    return Ok(false);
                };
                let pos = |i: usize| {
                    point(
                        g.track.left() + g.track.size.width * (i as f32 / (n - 1) as f32),
                        g.track.center().y,
                    )
                };
                let test = p.strip_test.as_ref().unwrap();
                let number = root.read(cx).probes[HUD_COUNTER].get().center();
                // 两格输入必须在画布有真实的 0→1→2 提交序列。和拖动测速分段，避免
                // 测试本身把冷页预热；所有文件由命令行入口复制到临时目录。
                if phase < 5 {
                    if n < 8 {
                        return Ok(false);
                    }
                    match phase {
                        0 if ready && p.smoke_readable() => {
                            if p.index != 0 {
                                root.update(cx, |v, cx| v.act(Cmd::Jump(0), w, cx));
                                return Ok(false);
                            }
                            before = (test.requests, test.probes);
                            hover(w, cx, pos(n - 1));
                            since = Instant::now();
                            phase = 1;
                        }
                        1 if since.elapsed() >= Duration::from_millis(160) => {
                            let tip = root
                                .read(cx)
                                .tracks
                                .hint
                                .get()
                                .ok_or_else(|| anyhow::anyhow!("悬停未绘制页码浮标"))?;
                            ensure!(
                                tip.right() <= screen.width
                                    && tip.left() >= px(0.)
                                    && tip.bottom() < g.track.top(),
                                "浮标越界或遮挡轨道"
                            );
                            ensure!(
                                p.index == 0 && (test.requests, test.probes) == before,
                                "悬停意外调度或跳转"
                            );
                            // 冷页与回看在同一个事件回调内完成。工作线程没有机会在两次绘制间提交新像素。
                            let first = p.smoke_draws();
                            ensure!(!first.is_empty());
                            let held = test.held;
                            let hits = test.read_hits;
                            root.update(cx, |v, cx| v.act(Cmd::Jump(4), w, cx));
                            draw(w, cx);
                            let p = tab(cx, id).picture().unwrap();
                            ensure!(
                                p.strip_test.as_ref().unwrap().held > held
                                    && p.smoke_draws() == first,
                                "候场丢失原有纹理"
                            );
                            // 候场时页码已经变成 4，但右键应命中眼前的第 0 页。
                            press(w, cx, point(screen.width * 0.5, screen.height * 0.5), MouseButton::Right, 1);
                            ensure!(tab(cx, id).picture().unwrap().smoke_menu_index() == Some(0), "候场菜单误指向未显示的目标");
                            let path=tab(cx,id).picture().unwrap().files[0].clone();
                            draw(w,cx);
                            root.update(cx,|v,cx|super::check_popup(v,&path,w,cx))?;
                            shortcut(w, cx, "escape");
                            root.update(cx, |v, cx| v.act(Cmd::Jump(0), w, cx));
                            draw(w, cx);
                            let p = tab(cx, id).picture().unwrap();
                            ensure!(
                                p.strip_test.as_ref().unwrap().read_hits > hits,
                                "回看未命中已读层"
                            );
                            ensure!(p.smoke_draws() == first, "回看首帧降清");
                            println!(
                                "浮标实测 {:?}，纯悬停零请求；候场菜单命中原页，候场与回看首帧复用 {} 个原纹理",
                                tip,
                                first.len()
                            );
                            tab_mut(cx, id).picture_mut().unwrap().slides.playing = true;
                            draw(w, cx);
                            ensure!(
                                tab(cx, id).picture().unwrap().slides.scheduled(),
                                "幻灯未启动"
                            );
                            scroll_at(w, cx, number, false, -2.);
                            let slides = &mut tab_mut(cx, id).picture_mut().unwrap().slides;
                            ensure!(
                                !slides.scheduled() && slides.playing,
                                "手动翻页未撤销旧定时或错误停播"
                            );
                            slides.playing = false;
                            println!("幻灯手动翻页撤销旧截止时间通过");
                            ensure!(
                                tab(cx, id).picture().unwrap().index == 1,
                                "两格同包跳过中间组"
                            );
                            phase = 2;
                        }
                        2 if shown && p.index == 2 => {
                            ensure!(
                                test.history.ends_with(&[0, 1, 2]),
                                "中间页未实际上屏：{:?}",
                                test.history
                            );
                            scroll_at(w, cx, number, false, -3.);
                            ensure!(
                                tab(cx, id).picture().unwrap().index == 5,
                                "快扫没有归并到终点"
                            );
                            phase = 3;
                        }
                        3 if shown && p.index == 5 => {
                            ensure!(test.history.ends_with(&[2, 5]), "快扫补播过时帧");
                            println!(
                                "页码滚轮实际提交 {:?}，离散中间页和快滚合并通过",
                                test.history
                            );
                            root.update(cx, |v, cx| {
                                v.act(Cmd::Jump(0), w, cx);
                                v.act(Cmd::PictureReload, w, cx);
                            });
                            phase = 4;
                        }
                        4 if ready && p.index == 0 => {
                            hover(w, cx, pos(0));
                            since = Instant::now();
                            phase = 5;
                        }
                        _ => {}
                    }
                    draw(w, cx);
                    return Ok(false);
                }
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
                         用时 {ms:.1} ms，松手到正式图就绪 {settle:.1} ms"
                    );
                    if double {
                        println!(
                            "中清交付 {} 次，已读回看 {} 次，候场回放 {} 帧",
                            test.mid, test.read_hits, test.held
                        );
                        // 双页稳定后依次右键中缝两侧，不能总是落到首图。
                    let files = p.files.clone();
                    let mut sides = vec![];
                    for offset in [-36., 36.] {
                        let at = point(screen.width * 0.5 + px(offset), screen.height * 0.5);
                        press(w, cx, at, MouseButton::Right, 1);
                        draw(w, cx);
                        let hit = tab(cx, id).picture().unwrap().smoke_menu_index().unwrap();
                        root.update(cx,|v,cx|super::check_popup(v,&files[hit],w,cx))?;
                        sides.push(hit);
                        shortcut(w,cx,"escape");
                        draw(w,cx);
                    }
                    sides.sort_unstable();
                    ensure!(sides == [3,4], "双页右键没有绑定命中画面：{sides:?}");
                    println!("双页两侧菜单分别绑定原件 OK");
                    return Ok(true);
                    }
                    root.update(cx, |v, cx| {
                        v.act(Cmd::Layout(PageLayoutMode::Double), w, cx);
                        v.act(Cmd::Jump(0), w, cx);
                        // 两轮都从冷工作集开始，避免单页留下的已读帧直接满足双页投影，
                        // 既扰动命中统计，又让“等待重解”永远等不到并不需要的任务。
                        v.act(Cmd::PictureReload, w, cx);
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
                    press(w, cx, pos(1), MouseButton::Right, 1);
                    w.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            position: pos(1),
                            button: MouseButton::Right,
                            ..Default::default()
                        }),
                        cx,
                    );
                    ensure!(
                        matches!(
                            root.read(cx).drag,
                            Some(Drag::Picture(picture::Grab::Strip(..)))
                        ),
                        "左键抓条被右键打断"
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
                        tab(cx, id).picture().unwrap().indicator() == i,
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
