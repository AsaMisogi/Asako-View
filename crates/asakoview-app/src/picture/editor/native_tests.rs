//! 测试窗口仅操作隔离目录与自己的输入端点，不修改用户剪贴板、主题或原件。
use super::*;
use crate::test_input::{click, draw, hover, press, release, shortcut};
use gpui::{EntityInputHandler, MouseMoveEvent, PlatformInput, WindowHandle};

async fn ready(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<TabId> {
    let start = Instant::now();
    loop {
        let handle = reader.update(cx, |_, w, _| w.window_handle())?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        if let Some(id) = reader.update(cx, |v, _, cx| {
            let id = v.nav.reading()?;
            let e = &tab(cx, id).picture()?.editor;
            (!e.busy() && e.preview.is_some() && e.tiles.ready).then_some(id)
        })? {
            return Ok(id);
        }
        ensure!(start.elapsed() < Duration::from_secs(20), "编辑预览超时");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

fn move_pressed(w: &mut Window, cx: &mut App, position: Point<Pixels>) {
    w.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            pressed_button: Some(MouseButton::Left),
            position,
            ..Default::default()
        }),
        cx,
    );
    draw(w, cx);
}

fn move_dial(w: &mut Window, cx: &mut App, from: Point<Pixels>, to: Point<Pixels>) -> Result<()> {
    draw(w, cx);
    hover(w, cx, from);
    press(w, cx, from, MouseButton::Left, 1);
    ensure!(w.captured_hitbox().is_some(), "圆盘标题未捕获鼠标 {from:?}");
    move_pressed(w, cx, to);
    release(w, cx, to, 1);
    draw(w, cx);
    ensure!(w.captured_hitbox().is_none());
    Ok(())
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("示例.png");
    let pixels = RgbaImage::from_fn(2800, 1800, |x, y| {
        let shade = if x == 1400 {
            0
        } else {
            ((x / 19 + y / 19) % 2 * 12) as u8
        };
        image::Rgba([171 + shade, (100 + y / 17) as u8, 177 + shade, 255])
    });
    pixels.save(&path)?;
    let handle = reader.update(cx, |_, w, cx| {
        w.resize(size(px(1220.), px(820.)));
        state(cx).config.theme_id = "obsidian".into();
        state(cx).config.follow_system_theme = false;
        state(cx).config.dark_mode = Some(false);
        w.window_handle()
    })?;
    routing::open_editor(Some(reader), EditRequest::Images(vec![path.clone()]), cx).await;
    let id = ready(reader, cx).await?;
    let key = |cx: &mut gpui::AsyncApp, k| {
        handle.update(cx, |_, w, cx| {
            shortcut(w, cx, k);
            draw(w, cx);
        })
    };
    let action =
        |cx: &mut gpui::AsyncApp, a| reader.update(cx, |v, w, cx| v.edit_action(id, a, w, cx));
    let drag = |cx: &mut gpui::AsyncApp, a: XY, b: XY| {
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            let s = &pic(cx, id).editor.stage;
            let (from, to) = (s.project(a), s.project(b));
            press(w, cx, from, MouseButton::Left, 1);
            move_pressed(w, cx, to);
            release(w, cx, to, 1);
            draw(w, cx);
        })
    };
    key(cx, "ctrl-1")?;
    ready(reader, cx).await?;
    reader.update(cx, |_, w, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.stage.zoom == 1. && (e.stage.scale() * w.scale_factor() as f64 - 1.).abs() < 0.0001
        );
        ensure!(e.preview.as_ref().unwrap().full.dimensions() == (2800, 1800));
        ensure!(
            engine::sample_pixel(
                e.doc().unwrap(),
                &e.preview.as_ref().unwrap().full,
                1400,
                900,
                false
            ) == Some(pixels[(1400, 900)].0)
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "ctrl-0")?;
    key(cx, "c")?;
    drag(cx, (400., 300.), (2400., 1500.))?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.history.depth() == 0 && e.crop.and_then(|c| c.crop).is_some(),
            "裁剪未停留在草稿"
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "enter")?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        ensure!(
            e.history.depth() == 1 && e.size() == Some((2000, 1200)),
            "确认后尺寸 {:?}",
            e.size()
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "c")?;
    reader.update(cx, |v, _, cx| {
        let before = pic(cx, id).editor.crop.unwrap().crop.unwrap();
        for n in [18.5, -45., 36.2, 0.] {
            v.param_change(id, Param::Level, n, true, cx);
        }
        let after = pic(cx, id).editor.crop.unwrap().crop.unwrap();
        assert!((before.x - after.x).abs() < 0.001 && (before.y - after.y).abs() < 0.001);
        assert_eq!((before.w, before.h), (after.w, after.h));
    })?;
    ready(reader, cx).await?;
    drag(cx, (400., 300.), (120., 120.))?;
    reader.update(cx, |_, _, cx| {
        assert!(pic(cx, id).editor.size().unwrap().0 > 2000)
    })?;
    key(cx, "escape")?;
    key(cx, "ctrl-z")?;
    key(cx, "c")?;
    reader.update(cx, |v, _, cx| {
        v.param_change(id, Param::Level, 45., true, cx)
    })?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        assert!(e.crop.unwrap().auto_inscribe && e.size().unwrap().0 < 1800);
    })?;
    key(cx, "escape")?;
    key(cx, "b")?;
    reader.update(cx, |v, w, cx| {
        v.open_param(id, FieldKind::Number(Param::Diameter), w, cx);
        v.field.set("21");
    })?;
    key(cx, "up")?;
    key(cx, "enter")?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(pic(cx, id).editor.brush().diameter_px, 22.)
    })?;
    drag(cx, (400., 900.), (2100., 900.))?;
    key(cx, "e")?;
    drag(cx, (1400., 840.), (1400., 960.))?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        let d = e.doc().unwrap();
        let pixel = |x| engine::sample_pixel(d, &e.preview.as_ref().unwrap().full, x, 900, true);
        ensure!(
            e.history.depth() == 2
                && pixel(1400) == Some(pixels[(1400, 900)].0)
                && pixel(1200) == Some(e.options.color),
            "橡皮不应清除整笔"
        );
        Ok::<_, anyhow::Error>(())
    })??;
    action(cx, Action::New(false))?;
    let layer = reader.update(cx, |_, _, cx| {
        pic(cx, id).editor.doc().unwrap().selected().unwrap()
    })?;
    action(cx, Action::Visible(layer))?;
    action(cx, Action::Order(false))?;
    reader.update(cx, |_, _, cx| {
        let d = pic(cx, id).editor.doc().unwrap();
        assert!(d.layers()[1].id() == layer && !d.layer(layer).unwrap().visible());
    })?;
    key(cx, "m")?;
    drag(cx, (620., 300.), (1800., 1100.))?;
    action(cx, Action::Copy(Sample::Merged))?;
    ready(reader, cx).await?;
    reader.update(cx, |_, _, cx| {
        assert!(matches!(
            pic(cx, id).editor.doc().unwrap().current().unwrap().kind(),
            LayerKind::Bitmap(_)
        ))
    })?;
    action(cx, Action::CropSelection)?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(pic(cx, id).editor.size(), Some((1180, 800)))
    })?;
    key(cx, "ctrl-z")?;
    key(cx, "t")?;
    drag(cx, (720., 500.), (720., 500.))?;
    let input = reader.update(cx, |_, _, cx| {
        pic(cx, id).editor.text.as_ref().unwrap().input.clone()
    })?;
    handle.update(cx, |_, w, cx| {
        input.update(cx, |i, cx| {
            i.replace_and_mark_text_in_range(None, "zhong", Some(5..5), w, cx);
            assert_eq!(i.marked_text_range(w, cx), Some(0..5));
            i.replace_text_in_range(None, "中文 🌱", w, cx);
            assert_eq!(i.text_length_utf16(w, cx), Some(5));
            assert!(
                i.bounds_for_range(5..5, Default::default(), w, cx)
                    .is_some()
            );
        });
        draw(w, cx);
    })?;
    key(cx, "enter")?;
    handle.update(cx, |_, w, cx| {
        input.update(cx, |i, cx| i.replace_text_in_range(None, "Asako", w, cx))
    })?;
    key(cx, "shift-left")?;
    reader.update(cx, |_, _, cx| {
        let f = &pic(cx, id).editor.text.as_ref().unwrap().field;
        assert_eq!(&f.value[f.selected.clone()], "o");
    })?;
    // 抓手独立于字形，拖动不能改变文本选择或提前提交。
    let grip = reader.update(cx, |_, _, cx| pic(cx, id).editor.grip().unwrap().center())?;
    handle.update(cx, |_, w, cx| {
        let end = grip + point(px(72.), px(42.));
        hover(w, cx, grip);
        draw(w, cx);
        press(w, cx, grip, MouseButton::Left, 1);
        assert!(matches!(
            pic(cx, id).editor.gesture,
            Some(Gesture::MoveText(..))
        ));
        move_pressed(w, cx, end);
        release(w, cx, end, 1);
        draw(w, cx);
        let e = &pic(cx, id).editor;
        let grip = e.grip().unwrap();
        assert!(
            (grip.center().x - end.x).abs() < px(1.) && (grip.center().y - end.y).abs() < px(1.)
        );
    })?;
    let anchor = reader.update(cx, |_, _, cx| {
        pic(cx, id).editor.text.as_ref().unwrap().object.position
    })?;
    key(cx, "ctrl-enter")?;
    let hit = (anchor.0 + 10., anchor.1 + 18.);
    drag(cx, hit, hit)?;
    reader.update(cx, |_, _, cx| {
        assert_eq!(
            pic(cx, id).editor.text.as_ref().unwrap().field.value,
            "中文 🌱\nAsako"
        )
    })?;
    key(cx, "escape")?;
    key(cx, "v")?;
    handle.update(cx, |_, w, cx| {
        let pos = pic(cx, id).editor.stage.project(hit);
        press(w, cx, pos, MouseButton::Left, 2);
        release(w, cx, pos, 2);
        draw(w, cx);
        assert!(pic(cx, id).editor.typing());
    })?;
    key(cx, "escape")?;
    key(cx, "ctrl-d")?;
    key(cx, "u")?;
    action(cx, Action::Fill(true))?;
    drag(cx, (200., 740.), (760., 1120.))?;
    drag(cx, (520., 890.), (620., 990.))?;
    drag(cx, (860., 1220.), (1100., 1320.))?;
    let shape = reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        let r = e.object_rect().unwrap();
        assert!(
            (r.x - 300.).abs() < 1. && (r.w - 800.).abs() < 1. && (r.h - 480.).abs() < 1.,
            "{r:?}"
        );
        e.doc().unwrap().selected().unwrap()
    })?;
    key(cx, "g")?;
    drag(cx, (440., 900.), (980., 900.))?;
    let effect = reader.update(cx, |_, _, cx| {
        let d = pic(cx, id).editor.doc().unwrap();
        assert!(matches!(
            d.current().unwrap().kind(),
            LayerKind::Effect(Effect {
                filter: Filter::Mosaic { .. },
                mask: EffectMask::Brush(_)
            })
        ));
        d.selected().unwrap()
    })?;
    action(cx, Action::Gaussian(true))?;
    drag(cx, (1700., 580.), (1980., 580.))?;
    reader.update(cx, |_, _, cx| {
        let d = pic(cx, id).editor.doc().unwrap();
        assert!(matches!(
            d.current().unwrap().kind(),
            LayerKind::Effect(Effect {
                filter: Filter::Gaussian { .. },
                mask: EffectMask::Brush(_)
            })
        ));
        assert!(d.layer(effect).is_ok());
    })?;
    key(cx, "e")?;
    handle.update(cx, |_, w, cx| {
        let e = &pic(cx, id).editor;
        let depth = e.history.depth();
        let source = e.preview.as_ref().unwrap().full.clone();
        let pos = e.stage.project((540., 900.));
        let pixel = |cx: &App, x| {
            engine::sample_pixel(pic(cx, id).editor.doc().unwrap(), &source, x, 900, true)
        };
        assert_ne!(pixel(cx, 540), Some(pixels[(540, 900)].0));
        press(w, cx, pos, MouseButton::Left, 1);
        assert_eq!(
            pixel(cx, 540),
            Some(pixels[(540, 900)].0),
            "按下就应同时擦穿马赛克、形状与画笔"
        );
        assert_ne!(pixel(cx, 490), Some(pixels[(490, 900)].0));
        assert_eq!(pic(cx, id).editor.history.depth(), depth);
        release(w, cx, pos, 1);
        assert_eq!(pic(cx, id).editor.history.depth(), depth + 1);
        // 再点软边会继续擦除半透明像素；在所有标注范围外验证真正的空手势。
        let blank = pic(cx, id).editor.stage.project((2530., 1480.));
        click(w, cx, blank);
        assert_eq!(pic(cx, id).editor.history.depth(), depth + 1, "擦空不入栈");
    })?;
    key(cx, "v")?;
    action(cx, Action::Page(Panel::Layers))?;
    action(cx, Action::Collapse)?;
    drag(cx, (720., 900.), (720., 900.))?;
    reader.update(cx, |v, _, cx| {
        let e = &pic(cx, id).editor;
        assert_eq!(e.panel, Panel::Properties);
        assert!(!e.collapsed);
        // 选中对象导致的自动露出不能改掉刚才的手动收起记忆。
        assert!(prefs(cx).pictures.editor_sidebar_folded);
        assert_eq!(e.doc().unwrap().selected(), Some(effect));
        v.param_change(id, Param::Block, 42., true, cx);
        v.param_change(id, Param::Alpha, 65., true, cx);
        let l = pic(cx, id).editor.doc().unwrap().layer(effect).unwrap();
        assert_eq!(l.opacity(), 0.65);
        assert!(matches!(
            l.kind(),
            LayerKind::Effect(Effect {
                filter: Filter::Mosaic { block_px: 42 },
                ..
            })
        ));
    })?;
    drag(cx, (480., 1100.), (480., 1100.))?;
    key(cx, "shift-right")?;
    key(cx, "down")?;
    reader.update(cx, |_, _, cx| {
        let d = pic(cx, id).editor.doc().unwrap();
        assert_eq!(d.selected(), Some(shape));
        let r = d.layer_bounds(shape).unwrap();
        assert!(
            (r.x - 310.).abs() < 0.1 && (r.y - 841.).abs() < 0.1,
            "{r:?}"
        );
    })?;
    key(cx, "backspace")?;
    reader.update(cx, |_, _, cx| {
        assert!(pic(cx, id).editor.doc().unwrap().layer(shape).is_err())
    })?;
    key(cx, "ctrl-z")?;
    key(cx, "g")?;
    action(cx, Action::Region(Some(false)))?;
    drag(cx, (1440., 880.), (1940., 1280.))?;
    drag(cx, (1940., 1280.), (2160., 1320.))?;
    drag(cx, (1600., 1080.), (1640., 1130.))?;
    action(cx, Action::Region(Some(true)))?;
    key(cx, "enter")?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, id).editor;
        let LayerKind::Effect(Effect {
            mask: EffectMask::Ellipse(r),
            ..
        }) = e.doc().unwrap().current().unwrap().kind()
        else {
            anyhow::bail!("椭圆区域未提交")
        };
        ensure!(
            (r.x - 1480.).abs() < 1.
                && (r.y - 930.).abs() < 1.
                && (r.w - 720.).abs() < 1.
                && (r.h - 440.).abs() < 1.,
            "区域移动或缩放失败：{r:?}"
        );
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "ctrl-z")?;
    key(cx, "a")?;
    let adjust = reader.update(cx, |v, _, cx| {
        let depth = pic(cx, id).editor.history.depth();
        v.param_change(id, Param::Brightness, 12., false, cx);
        let e = &pic(cx, id).editor;
        assert_eq!(Param::Brightness.value(e), 12.);
        assert_eq!(e.history.depth(), depth);
        v.param_change(id, Param::Brightness, 18., true, cx);
        let e = &pic(cx, id).editor;
        assert_eq!(e.history.depth(), depth + 1);
        e.doc().unwrap().selected().unwrap()
    })?;
    action(cx, Action::Layer(shape))?;
    reader.update(cx, |v, _, cx| {
        v.param_change(id, Param::Contrast, 5., true, cx);
        let d = pic(cx, id).editor.doc().unwrap();
        assert_eq!(d.selected(), Some(adjust));
        assert_eq!(
            d.layers()
                .iter()
                .filter(|l| matches!(l.kind(), LayerKind::Adjustment(_)))
                .count(),
            1
        );
    })?;
    key(cx, "c")?;
    drag(cx, (360., 190.), (2470., 1610.))?;
    action(cx, Action::Dial)?;
    let title = reader.update(cx, |v, w, cx| {
        point(w.viewport_size().width - px(160.), px(v.header(cx) + 71.))
    })?;
    handle.update(cx, |_, w, cx| {
        let to = point(px(176.), px(192.));
        move_dial(w, cx, title, to)?;
        assert_eq!(Param::Angle.value(&pic(cx, id).editor), 0.);
        // 在移位后的关闭按钮点击；不能误触画布或把角度提交到历史。
        // 初始贴右边 8 px，按下点距右沿 152 px，关闭按钮距右沿 22 px。
        let close = to + point(px(130.), px(0.));
        hover(w, cx, close);
        click(w, cx, close);
        ensure!(!pic(cx, id).editor.dial_open, "浮窗未移动到目标坐标");
        Ok::<_, anyhow::Error>(())
    })??;
    key(cx, "escape")?;
    // 样板不随批量窗口撤销，局部复制层不会贴到第二张。成片回读必须是全分辨率。
    let target = tmp.path().join("另一张.png");
    RgbaImage::from_pixel(2480, 420, image::Rgba([32, 90, 118, 255])).save(&target)?;
    let depth = reader.update(cx, |_, _, cx| pic(cx, id).editor.history.depth())?;
    let bid = reader.update(cx, |v, w, cx| {
        let request = EditRequest::from_sample(
            vec![target.clone()],
            path.clone(),
            Some(&pic(cx, id).editor),
        );
        v.open_image_editor(request, w, cx).unwrap()
    })?;
    ready(reader, cx).await?;
    reader.update(cx, |v, w, cx| {
        assert!(!pic(cx, bid).editor.collapsed);
        v.edit_action(bid, Action::Collapse, w, cx);
        assert!(prefs(cx).pictures.batch_sidebar_folded);
        v.edit_action(bid, Action::Collapse, w, cx);
        assert!(!prefs(cx).pictures.batch_sidebar_folded);
        v.edit_action(bid, Action::Undo, w, cx);
        assert_eq!(pic(cx, id).editor.history.depth(), depth);
        assert_eq!(pic(cx, bid).editor.history.depth(), depth - 1);
        v.focus_item(bid, 0, cx);
    })?;
    ready(reader, cx).await?;
    reader.update(cx, |v, w, cx| {
        let e = &pic(cx, bid).editor;
        assert!(
            !e.doc()
                .unwrap()
                .layers()
                .iter()
                .any(|l| matches!(l.kind(), LayerKind::Bitmap(_)))
        );
        assert!(e.skipped > 0);
        v.edit_action(bid, Action::Format(Format::Jpeg), w, cx);
    })?;
    let start = Instant::now();
    while reader.update(cx, |_, _, cx| {
        pic(cx, bid).editor.batch.as_ref().unwrap().plan.is_some()
    })? {
        ensure!(start.elapsed() < Duration::from_secs(5));
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
    reader.update(cx, |v, w, cx| {
        v.edit_action(bid, Action::Queue(queue::Command::Proof), w, cx)
    })?;
    ready(reader, cx).await?;
    key(cx, "ctrl-1")?;
    reader.update(cx, |_, _, cx| {
        let e = &pic(cx, bid).editor;
        let proof = e.comparison.as_ref().context("没有成片")?;
        ensure!(
            proof.source.dimensions() == (2480, 420)
                && proof.bytes.unwrap() > 0
                && e.stage.zoom == 1.
        );
        Ok::<_, anyhow::Error>(())
    })??;
    // 两种编辑器的开合状态分别通过磁盘配置初始化，不借用此前的活动 Editor。
    reader.update(cx, |v, w, cx| -> Result<()> {
        v.edit_action(id, Action::Page(Panel::Properties), w, cx);
        v.edit_action(bid, Action::Collapse, w, cx);
        let settings = tmp.path().join("侧栏.toml");
        app(cx).config.save(&settings)?;
        state(cx).config = AppConfig::load(&settings)?;
        v.open_image_editor(EditRequest::Images(vec![path.clone()]), w, cx);
        ensure!(!pic(cx, v.nav.reading().unwrap()).editor.collapsed);
        let new = v
            .open_image_editor(EditRequest::batch(vec![path.clone()]), w, cx)
            .unwrap();
        ensure!(pic(cx, new).editor.collapsed);
        Ok(())
    })??;
    ensure!(asakoview_image::decode(&path)? == pixels);
    Ok(())
}
#[test]
#[ignore = "独立运行 GPUI 窗口"]
fn picture_editor_roundtrip() -> Result<()> {
    crate::window::native_tests::run(exercise)
}

// 显式提供两张本机样图才展示窗口，常规回归不依赖任何特定图片或屏幕位置。
// 标题只在原像素就绪后设置，供外部 Windows 截图工具按窗口定位。
#[test]
#[ignore = "ASAKO_EDITOR_REVIEW=深色样图路径;浅色样图路径"]
fn picture_editor_visual_review() -> Result<()> {
    crate::window::native_tests::run(async |reader, cx| {
        let input = std::env::var_os("ASAKO_EDITOR_REVIEW").context("需要两张样图")?;
        let samples = std::env::split_paths(&input).collect::<Vec<_>>();
        ensure!(samples.len() == 2);
        let tmp = tempfile::tempdir()?;
        let handle = reader.update(cx, |_, w, cx| {
            state(cx).config.theme_id = "obsidian".into();
            state(cx).config.follow_system_theme = false;
            crate::tray::reveal(w);
            w.activate_window();
            w.window_handle()
        })?;
        for (file, dark) in samples.iter().zip([true, false]) {
            reader.update(cx, |_, w, cx| {
                state(cx).config.dark_mode = Some(dark);
                w.set_window_title("AsakoReviewLoading");
            })?;
            let path = tmp
                .path()
                .join(if dark { "流光序曲" } else { "山间晨雾" })
                .with_extension(file.extension().unwrap());
            std::fs::copy(file, &path)?;
            routing::open_editor(Some(reader), EditRequest::Images(vec![path]), cx).await;
            reader.update(cx, |_, w, _| w.resize(size(px(1496.), px(886.))))?;
            let id = ready(reader, cx).await?;
            let (width, height) = reader.update(cx, |_, _, cx| {
                pic(cx, id).editor.doc().unwrap().dimensions()
            })?;
            let key = |cx: &mut gpui::AsyncApp, k| {
                handle.update(cx, |_, w, cx| {
                    shortcut(w, cx, k);
                    draw(w, cx);
                })
            };
            let slide = |cx: &mut gpui::AsyncApp, p, n| {
                reader.update(cx, |v, _, cx| v.param_change(id, p, n, true, cx))
            };
            let stroke = |cx: &mut gpui::AsyncApp, a: XY, b: XY| {
                handle.update(cx, |_, w, cx| {
                    draw(w, cx);
                    let project = |(x, y): XY| {
                        pic(cx, id)
                            .editor
                            .stage
                            .project((x * width as f64, y * height as f64))
                    };
                    let (start, end) = (project(a), project(b));
                    press(w, cx, start, MouseButton::Left, 1);
                    move_pressed(w, cx, end);
                    release(w, cx, end, 1);
                    draw(w, cx);
                })
            };
            if dark {
                key(cx, "g")?;
                slide(cx, Param::Block, width as f32 * 0.016)?;
                slide(cx, Param::Diameter, width as f32 * 0.125)?;
                stroke(cx, (0.52, 0.63), (0.78, 0.49))?;
                key(cx, "e")?;
                slide(cx, Param::Diameter, width as f32 * 0.052)?;
                stroke(cx, (0.65, 0.59), (0.69, 0.7))?;
                key(cx, "t")?;
                slide(cx, Param::Size, width as f32 * 0.046)?;
                slide(cx, Param::Weight, 600.)?;
                reader.update(cx, |v, w, cx| v.edit_action(id, Action::Color(6), w, cx))?;
                stroke(cx, (0.085, 0.14), (0.085, 0.14))?;
                let input = reader.update(cx, |_, _, cx| {
                    pic(cx, id).editor.text.as_ref().unwrap().input.clone()
                })?;
                handle.update(cx, |_, w, cx| {
                    input.update(cx, |i, cx| i.replace_text_in_range(None, "流光序曲", w, cx))
                })?;
            } else {
                key(cx, "c")?;
                // 给拖离检查器的浮窗留出左侧位置，八个手柄全部可见。
                let left = reader.update(cx, |_, _, cx| {
                    let s = &pic(cx, id).editor.stage;
                    ((px(376.) - s.frame.left()) / s.frame.size.width).max(0.22) as f64
                })?;
                stroke(cx, (left, 0.12), (0.945, 0.89))?;
                reader.update(cx, |v, w, cx| {
                    v.edit_action(id, Action::Ratio(CropAspect::SixteenNine), w, cx)
                })?;
                slide(cx, Param::Level, 3.2)?;
                reader.update(cx, |v, w, cx| v.edit_action(id, Action::Dial, w, cx))?;
                let title = reader.update(cx, |v, w, cx| {
                    point(w.viewport_size().width - px(160.), px(v.header(cx) + 71.))
                })?;
                handle.update(cx, |_, w, cx| {
                    move_dial(w, cx, title, point(px(184.), px(185.)))
                })??;
            }
            ready(reader, cx).await?;
            handle.update(cx, |_, w, cx| {
                hover(w, cx, point(px(110.), px(85.)));
                draw(w, cx);
                w.set_window_title(if dark {
                    "AsakoReviewDark"
                } else {
                    "AsakoReviewLight"
                });
                w.refresh();
            })?;
            cx.background_executor().timer(Duration::from_secs(5)).await;
        }
        Ok(())
    })
}

/// 验证实际 GPUI 事件路由（含按下和抬起都早于后台回调），不访问剪贴板和用户配置。
#[test]
#[ignore = "独立运行 GPUI 窗口"]
fn editor_selection_and_sampling() -> Result<()> {
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("像素.png");
        let image = RgbaImage::from_fn(1100, 680, |x, y| {
            let color = if (300..530).contains(&x) && (230..450).contains(&y) {
                [220, 20, 60, 255]
            } else {
                [79 + (x / 12) as u8, 162 + (y / 12) as u8, 220, 255]
            };
            image::Rgba(color)
        });
        image.save(&path)?;
        let review = std::env::var_os("ASAKO_INTERACTION_REVIEW").is_some();
        let handle = reader.update(cx, |_, w, cx| {
            w.resize(size(px(1340.), px(880.)));
            state(cx).config.follow_system_theme = false;
            state(cx).config.dark_mode = Some(true);
            if review {
                crate::tray::reveal(w);
                w.activate_window();
            }
            w.window_handle()
        })?;
        routing::open_editor(Some(reader), EditRequest::Images(vec![path]), cx).await;
        let id = ready(reader, cx).await?;
        let key = |cx: &mut gpui::AsyncApp, k| {
            handle.update(cx, |_, w, cx| {
                shortcut(w, cx, k);
                draw(w, cx);
            })
        };
        let action =
            |cx: &mut gpui::AsyncApp, a| reader.update(cx, |v, w, cx| v.edit_action(id, a, w, cx));
        let drag = |cx: &mut gpui::AsyncApp, a: XY, b: XY| {
            handle.update(cx, |_, w, cx| {
                draw(w, cx);
                let s = &pic(cx, id).editor.stage;
                let (p, q) = (s.project(a), s.project(b));
                press(w, cx, p, MouseButton::Left, 1);
                move_pressed(w, cx, q);
                release(w, cx, q, 1);
                draw(w, cx);
            })
        };
        let show = async |cx: &mut gpui::AsyncApp, title: &'static str| -> Result<()> {
            if review {
                handle.update(cx, |_, w, cx| {
                    draw(w, cx);
                    w.set_window_title(title);
                    w.refresh();
                })?;
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
            Ok(())
        };
        key(cx, "m")?;
        action(cx, Action::Marquee(Marquee::Polygon))?;
        for p in [(286., 219.), (550., 206.), (560., 455.), (278., 470.)] {
            drag(cx, p, p)?;
        }
        key(cx, "backspace")?;
        drag(cx, (278., 470.), (278., 470.))?;
        key(cx, "enter")?;
        key(cx, "v")?;
        key(cx, "delete")?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert!(e.selection_active() && e.locked_background());
            assert_eq!(e.history.depth(), 0);
            assert!(e.selection_menu(e.stage.project((422., 300.))).is_some());
        })?;
        // 右键以实际蒙版为准。验证菜单本身能走到“解锁并移动”，且授权不等于写入。
        handle.update(cx, |_, w, cx| {
            let pos = pic(cx, id).editor.stage.project((422., 300.));
            press(w, cx, pos, MouseButton::Right, 1);
            draw(w, cx);
        })?;
        show(cx, "AsakoMenu").await?;
        key(cx, "down")?;
        key(cx, "down")?;
        key(cx, "enter")?;
        reader.update(cx, |_, _, cx| assert!(pic(cx, id).editor.unlock_move))?;
        drag(cx, (400., 300.), (401., 300.))?;
        reader.update(cx, |_, _, cx| {
            assert_eq!(pic(cx, id).editor.history.depth(), 0)
        })?;
        // 按住跨越块边界：起点已清空，代理移动到新位置，但历史仍然为空。
        handle.update(cx, |_, w, cx| {
            let stage = &pic(cx, id).editor.stage;
            let (a, b) = (stage.project((400., 300.)), stage.project((670., 300.)));
            press(w, cx, a, MouseButton::Left, 1);
            move_pressed(w, cx, b);
            input_frame::flush(id, false, w, cx);
            draw(w, cx);
        })?;
        for _ in 0..200 {
            if reader.update(cx, |_, _, cx| pic(cx, id).editor.tiles.proxy.is_some())? {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            let e = &pic(cx, id).editor;
            assert!(e.tiles.proxy.is_some(), "{}", e.notice);
            assert_eq!(e.history.depth(), 0);
        })?;
        show(cx, "AsakoProxy").await?;
        handle.update(cx, |_, w, cx| {
            let p = pic(cx, id).editor.stage.project((720., 300.));
            release(w, cx, p, 1);
            draw(w, cx);
        })?;
        ready(reader, cx).await?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert_eq!(e.history.depth(), 1, "{}", e.notice);
            assert!(e.in_selection((720., 300.)) && !e.in_selection((400., 300.)));
            let sample = |x| {
                engine::sample_pixel(
                    e.doc().unwrap(),
                    &e.preview.as_ref().unwrap().full,
                    x,
                    300,
                    true,
                )
                .unwrap()
            };
            assert_eq!(sample(720), [220, 20, 60, 255]);
            assert_eq!(sample(400)[3], 0);
        })?;
        key(cx, "ctrl-z")?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert!(e.in_selection((400., 300.)) && e.locked_background());
        })?;
        key(cx, "ctrl-y")?;
        let bounds = |cx: &mut gpui::AsyncApp| {
            reader.update(cx, |_, _, cx| {
                pic(cx, id)
                    .editor
                    .selection
                    .as_ref()
                    .unwrap()
                    .bounds()
                    .unwrap()
            })
        };
        let original = bounds(cx)?;
        key(cx, "shift-right")?;
        ready(reader, cx).await?;
        assert_eq!(bounds(cx)?, original.translate(10., 0.));
        key(cx, "ctrl-z")?;
        key(cx, "m")?;
        key(cx, "left")?;
        assert_eq!(bounds(cx)?, original.translate(-1., 0.));
        key(cx, "right")?;
        assert_eq!(bounds(cx)?, original);
        reader.update(cx, |_, _, cx| {
            assert_eq!(pic(cx, id).editor.history.depth(), 1)
        })?;
        action(cx, Action::Marquee(Marquee::Brush))?;
        action(cx, Action::Mask(MaskOp::Subtract))?;
        drag(cx, (721., 287.), (765., 395.))?;
        reader.update(cx, |_, _, cx| {
            assert!(!pic(cx, id).editor.in_selection((723., 290.)))
        })?;
        show(cx, "AsakoMask").await?;
        key(cx, "v")?;
        action(cx, Action::Cut(false))?;
        ready(reader, cx).await?;
        key(cx, "backspace")?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert_eq!(e.doc().unwrap().layers().len(), 2);
            assert_eq!(e.history.depth(), 3);
        })?;
        key(cx, "ctrl-z")?;
        key(cx, "ctrl-d")?;
        key(cx, "i")?;
        let pos = reader.update(cx, |_, _, cx| {
            pic(cx, id).editor.stage.project((672., 321.))
        })?;
        handle.update(cx, |_, w, cx| {
            press(w, cx, pos, MouseButton::Left, 1);
            draw(w, cx);
        })?;
        cx.background_executor()
            .timer(Duration::from_millis(300))
            .await;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            assert!(pic(cx, id).editor.lens().is_some());
            assert_eq!(pic(cx, id).editor.history.depth(), 2);
        })?;
        show(cx, "AsakoPicker").await?;
        handle.update(cx, |_, w, cx| release(w, cx, pos, 1))?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert_eq!(e.sampled, Some([220, 20, 60, 255]));
            assert_eq!(e.history.depth(), 2);
        })?;
        key(cx, "a")?;
        reader.update(cx, |v, _, cx| v.param_change(id, Param::Hue, 80., true, cx))?;
        ready(reader, cx).await?;
        show(cx, "AsakoHue").await?;
        key(cx, "t")?;
        drag(cx, (155., 100.), (155., 100.))?;
        let input = reader.update(cx, |_, _, cx| {
            pic(cx, id).editor.text.as_ref().unwrap().input.clone()
        })?;
        handle.update(cx, |_, w, cx| {
            input.update(cx, |i, cx| {
                i.replace_text_in_range(None, "Asako · 文字", w, cx)
            })
        })?;
        reader.update(cx, |v, _, cx| {
            v.param_change(id, Param::Size, 53.2, true, cx);
            v.param_change(id, Param::TextAngle, 17.5, true, cx);
        })?;
        ready(reader, cx).await?;
        show(cx, "AsakoText").await?;
        key(cx, "ctrl-enter")?;
        key(cx, "u")?;
        action(cx, Action::ShapeControls)?;
        drag(cx, (125., 300.), (340., 500.))?;
        drag(cx, (225., 365.), (460., 560.))?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert!(e.object_rect().is_none());
            assert_eq!(
                e.doc()
                    .unwrap()
                    .layers()
                    .iter()
                    .filter(|l| matches!(l.kind(), LayerKind::Shape(_)))
                    .count(),
                2
            );
        })?;
        key(cx, "v")?;
        reader.update(cx, |_, _, cx| {
            assert!(pic(cx, id).editor.object_rect().is_some())
        })?;
        action(cx, Action::Page(Panel::Layers))?;
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        show(cx, "AsakoLayers").await?;
        // Alt 在 V 下只给当前形状取色。拖动期间读数可见，但原图层与历史不能被改写。
        let (layer, depth, before, up) = handle.update(cx, |_, w, cx| {
            let e = &pic(cx, id).editor;
            let down = e.stage.project((971., 165.));
            let up = e.stage.project((985., 170.));
            let snapshot = (
                e.current_layer().unwrap().id(),
                e.history.depth(),
                e.options.color,
                up,
            );
            w.dispatch_event(
                PlatformInput::MouseDown(gpui::MouseDownEvent {
                    position: down,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: gpui::Modifiers {
                        alt: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                cx,
            );
            move_pressed(w, cx, up);
            input_frame::flush(id, false, w, cx);
            draw(w, cx);
            snapshot
        })?;
        handle.update(cx, |_, w, cx| {
            let e = &pic(cx, id).editor;
            assert!(e.show_sample() && e.panel == Panel::Layers);
            assert_eq!(e.history.depth(), depth);
            assert_eq!(e.options.color, before);
            release(w, cx, up, 1);
        })?;
        for _ in 0..200 {
            if reader.update(cx, |_, _, cx| pic(cx, id).editor.picker.is_none())? {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        ready(reader, cx).await?;
        reader.update(cx, |_, _, cx| {
            let e = &pic(cx, id).editor;
            assert_eq!(e.history.depth(), depth + 1, "{}", e.notice);
            assert!(e.tool == Tool::Move && e.panel == Panel::Layers);
            assert_eq!(e.current_layer().unwrap().id(), layer);
            assert_ne!(e.options.color, before);
        })?;
        key(cx, "b")?;
        let depth = reader.update(cx, |v, _, cx| {
            v.param_change(id, Param::Diameter, 512., true, cx);
            pic(cx, id).editor.history.depth()
        })?;
        drag(cx, (200., 200.), (815., 485.))?;
        ready(reader, cx).await?;
        reader.update(cx, |_, _, cx| {
            assert_eq!(pic(cx, id).editor.history.depth(), depth + 1)
        })?;
        key(cx, "e")?;
        reader.update(cx, |v, _, cx| {
            v.param_change(id, Param::Diameter, 512., true, cx)
        })?;
        drag(cx, (200., 200.), (815., 485.))?;
        ready(reader, cx).await?;
        reader.update(cx, |_, _, cx| {
            assert_eq!(pic(cx, id).editor.history.depth(), depth + 2)
        })?;
        Ok(())
    })
}
