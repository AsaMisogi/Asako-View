//! 真窗回归：自产两层 PSD，不依赖用户图片、系统缩略图缓存或手工键鼠输入。
use super::*;
use crate::test_input::{click, draw, hover, press, release, shortcut};
use anyhow::{Context as _, Result, ensure};
use gpui::{MouseMoveEvent, PlatformInput, WindowHandle};

fn two_layers() -> Vec<u8> {
    const N: usize = 160 * 100;
    let mut file = b"8BPS\0\x01".to_vec();
    file.extend([0; 6]);
    file.extend(3u16.to_be_bytes());
    file.extend(100u32.to_be_bytes());
    file.extend(160u32.to_be_bytes());
    file.extend([0, 8, 0, 3]);
    file.extend([0; 8]);
    let mut info = 2u16.to_be_bytes().to_vec();
    let mut pixels = Vec::new();
    let colors = [[220, 88, 44], [64, 128, 224]];
    // PSD 文件自底向上保存，UI 相反，首行应当是覆盖蓝色背景的橙色层。
    for (name, color) in [b"Sun", b"Sea"].into_iter().zip(colors).rev() {
        for n in [0i32, 0, 100, 160] {
            info.extend(n.to_be_bytes());
        }
        info.extend(3u16.to_be_bytes());
        for (i, v) in color.into_iter().enumerate() {
            info.extend((i as u16).to_be_bytes());
            info.extend(((N + 2) as u32).to_be_bytes());
            pixels.extend([0, 0]);
            pixels.extend([v; N]);
        }
        info.extend(b"8BIMnorm");
        info.extend([255, 0, 0, 0]);
        info.extend(12u32.to_be_bytes());
        info.extend([0; 8]);
        info.push(3);
        info.extend(name);
    }
    info.extend(pixels);
    file.extend((info.len() as u32 + 4).to_be_bytes());
    file.extend((info.len() as u32).to_be_bytes());
    file.extend(info);
    file.extend([0, 0]);
    for v in colors[0] {
        file.extend([v; N]);
    }
    file
}

async fn exercise(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("01.psd");
    std::fs::write(&file, two_layers())?;
    ensure!(
        asakoview_image::probe_psd_layers(&file)?.is_some_and(|t| t.has_multiple_layers()),
        "测试文件缺少图层"
    );
    let png = tmp.path().join("02.png");
    image::RgbaImage::from_pixel(400, 240, image::Rgba([61, 140, 80, 255])).save(&png)?;
    let (id, handle) = reader.update(cx, |v, w, cx| {
        w.resize(size(px(1300.), px(840.)));
        v.add_picture(file.clone(), true, false, None, w, cx);
        (v.nav.reading().unwrap(), w.window_handle())
    })?;
    let wait = async |cx: &mut gpui::AsyncApp, condition: fn(&Picture) -> bool| -> Result<()> {
        for _ in 0..180 {
            handle.update(cx, |_, w, cx| draw(w, cx))?;
            if reader.update(cx, |_, _, cx| condition(pic(cx, id)))? {
                return Ok(());
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        reader.update(cx, |_, _, cx| {
            let p = pic(cx, id);
            eprintln!(
                "files {:?}, hidden {}, index {}, layers {}",
                p.files,
                p.window_hidden,
                p.index,
                p.has_layers()
            );
            for a in p.assets.values() {
                eprintln!(
                    "probe {:?}, psd {}, error {:?}, ready {}",
                    a.probe.as_ref().map(|q| q.format),
                    a.psd.is_some(),
                    a.error,
                    a.ready
                );
            }
        })?;
        anyhow::bail!("窗口状态超时")
    };
    wait(cx, |p| {
        p.files.len() == 2 && p.has_layers() && p.assets[&p.path].preview.is_some()
    })
    .await
    .context("PSD 索引")?;
    reader.update(cx, |v, w, cx| {
        v.act(Cmd::PictureTool(Tool::Filmstrip), w, cx);
        v.act(Cmd::PictureTool(Tool::Layers), w, cx);
    })?;
    handle.update(cx, |_, w, cx| draw(w, cx))?;
    let r = reader.update(cx, |v, _, _| v.chrome.reader)?;
    ensure!(r.layers == 252. && r.film == filmstrip::HEIGHT, "{r:?}");
    let eye = point(px(r.actual.x + r.actual.w + 19.), px(r.actual.y + 96.));
    let tap = |cx: &mut gpui::AsyncApp, pt| {
        handle.update(cx, |_, w, cx| {
            hover(w, cx, pt);
            draw(w, cx);
            click(w, cx, pt);
            draw(w, cx);
        })
    };
    // 面板自己的关闭入口和工具栏必须写同一叶，换到无图层页只暂停显示。
    ensure!(
        cx.update(
            |cx| app(cx).config.pictures.layers_open && app(cx).config.pictures.filmstrip_open
        )
    );
    tap(
        cx,
        book_position::test_button(book_position::Probe::LayersClose)?,
    )?;
    ensure!(cx.update(|cx| !app(cx).config.pictures.layers_open));
    reader.update(cx, |v, w, cx| v.act(Cmd::PictureTool(Tool::Layers), w, cx))?;
    handle.update(cx, |_, w, cx| draw(w, cx))?;
    tap(cx, eye)?;
    wait(cx, |p| {
        p.assets[&p.path].psd.as_ref().unwrap().preview.is_some()
    })
    .await
    .context("点眼睛后合成")?;
    let color = reader.update(cx, |_, _, cx| {
        let a = &pic(cx, id).assets[&file];
        let pixel =
            |a: &raster::Asset| a.preview.as_ref().unwrap().1.as_bytes(0).unwrap()[..4].to_vec();
        (pixel(a), pixel(a.display()))
    })?;
    ensure!(
        color.0 == [44, 88, 220, 255] && color.1 == [224, 128, 64, 255],
        "{color:?}"
    );
    handle.update(cx, |_, w, cx| {
        hover(w, cx, point(px(550.), px(30.)));
        draw(w, cx);
    })?;
    reader.update(cx, |v, w, cx| {
        v.act(Cmd::PictureTool(Tool::FreeRotate), w, cx)
    })?;
    handle.update(cx, |_, w, cx| {
        draw(w, cx);
        shortcut(w, cx, "right");
        draw(w, cx);
    })?;
    let (pos, angle) = reader.update(cx, |v, _, cx| {
        (v.field.field_point(0), pic(cx, id).free_angle_deg)
    })?;
    ensure!((angle - 0.1).abs() < 0.01, "方向键微调 {angle}");
    let center = pos.context("数字输入框")? + point(px(40.), px(0.));
    handle.update(cx, |_, w, cx| {
        let from = center - point(px(0.), px(74.));
        let to = center + point(px(175.), px(-122.));
        hover(w, cx, from);
        draw(w, cx);
        press(w, cx, from, MouseButton::Left, 1);
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        draw(w, cx);
        release(w, cx, to, 1);
        draw(w, cx);
    })?;
    let a = reader.update(cx, |_, _, cx| pic(cx, id).free_angle_deg)?;
    ensure!((a - 55.).abs() < 4., "拖出圆盘 {a}");
    // 点击圆盘下方的顺时针按钮。重建离散方向后仍应显示刚才选择的底层。
    tap(cx, center + point(px(-22.), px(129.)))?;
    wait(cx, |p| {
        p.orientation.turns == 1
            && p.assets.get(&p.path).is_some_and(|a| {
                a.display().size == Some((100, 160))
                    && a.psd.as_ref().is_some_and(|d| d.preview.is_some())
            })
    })
    .await
    .context("旋转后重新合成")?;
    let total = reader.update(cx, |v, _, _| v.field.value.parse::<f32>())??;
    ensure!((total - a - 90.).abs() < 0.1, "总角度 {total}");
    handle.update(cx, |_, w, cx| {
        shortcut(w, cx, "escape");
        draw(w, cx);
    })?;
    tap(cx, eye)?;
    ensure!(reader.update(cx, |_, _, cx| {
        pic(cx, id).assets[&file]
            .psd
            .as_ref()
            .unwrap()
            .preview
            .is_none()
    })?);
    let (token, i) = reader.update(cx, |v, w, cx| {
        v.act(Cmd::PictureTool(Tool::Sampling), w, cx);
        let p = pic(cx, id);
        (p.assets[&file].preview.as_ref().unwrap().1.id, p.index)
    })?;
    handle.update(cx, |_, w, cx| draw(w, cx))?;
    // 下拉第二行为 Nearest，应只切换 GPU 模式，原纹理 ID 不能改变。
    tap(cx, point(eye.x, px(r.actual.y + 59.)))?;
    ensure!(
        reader.update(cx, |_, _, cx| {
            let p = pic(cx, id);
            p.prefs.sampling == asakoview_core::config::PictureSamplingMode::Nearest
                && p.assets[&file]
                    .preview
                    .as_ref()
                    .is_some_and(|(_, image)| image.id == token)
        })?,
        "邻近采样未生效或触发了重解码"
    );
    let offset = filmstrip::SLOT * if i == 0 { 0.5 } else { -0.5 };
    let next = point(
        px(r.actual.x + r.actual.w / 2. + offset),
        px(r.actual.y + r.actual.h + filmstrip::HEIGHT / 2.),
    );
    tap(cx, next)?;
    wait(cx, |p| p.path.ends_with("02.png") && !p.has_layers())
        .await
        .context("点击胶片切换到单层图")?;
    ensure!(cx.update(|cx| app(cx).config.pictures.layers_open));
    // 经典底栏、胶片和图层都应从重载配置初始化；旧签停留在无图层的 PNG。
    let path = tmp.path().join("图片设置.toml");
    let new_id = reader.update(cx, |v, w, cx| -> Result<_> {
        v.act(Cmd::DismissHud, w, cx);
        app(cx).config.save(&path)?;
        state(cx).config = AppConfig::load(&path)?;
        v.open_gallery(vec![file.to_string_lossy().into_owned()], 1, w, cx)?;
        let new_id = v.nav.reading().unwrap();
        let p = pic(cx, new_id);
        ensure!(p.bar_folded && p.bar_open.value() == 0. && p.filmstrip.open && p.layers.open);
        ensure!(!pic(cx, id).layers_open());
        Ok(new_id)
    })??;
    handle.update(cx, |_, w, cx| draw(w, cx))?;
    ensure!(reader.update(cx, |v, _, _| v.chrome.reader.bottom == 0.)?);
    reader.update(cx, |v, _, cx| v.fold_classic(new_id, false, cx))?;
    ensure!(cx.update(|cx| pic(cx, id).bar_folded && !app(cx).config.pictures.classic_bar_folded));
    Ok(())
}

#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn viewer_roundtrip() -> Result<()> {
    crate::window::native_tests::run(exercise)
}

fn double_click(w: &mut Window, cx: &mut App, center: Point<Pixels>) {
    hover(w, cx, center);
    for n in 1..=2 {
        press(w, cx, center, MouseButton::Left, n);
        release(w, cx, center, n);
        draw(w, cx);
    }
}

// 记录的自由倍率在解码前就能读到；位图要等本图真正上屏再操作。
async fn wait_for_canvas(
    handle: gpui::AnyWindowHandle,
    cx: &mut gpui::AsyncApp,
    ids: &[TabId],
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        if cx.update(|cx| {
            ids.iter().all(|&id| {
                let e = tab(cx, id);
                match e.picture() {
                    Some(p) => p
                        .presented
                        .as_ref()
                        .is_some_and(|f| f.matches(p) && !f.draws.is_empty()),
                    None => e.camera_factor() > 0.,
                }
            })
        }) {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "等待画布 {ids:?} 上屏超时");
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

/// 快捷键穿过真实输入分发，等首帧而不是等固定的解码时长。
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn boundary_and_inspect_roundtrip() -> Result<()> {
    use super::boundary::Edge::*;
    use BoundaryHint::*;
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let mut files = vec![];
        for (i, color) in [[0, 0, 0, 255], [0; 4], [255; 4]].into_iter().enumerate() {
            let file = tmp.path().join(format!("View-{i}.png"));
            image::RgbaImage::from_pixel(1100, 600, image::Rgba(color)).save(&file)?;
            files.push(file.to_string_lossy().into_owned());
        }
        let (id, handle) = reader.update(cx, |v, w, cx| -> Result<_> {
            w.resize(size(px(940.), px(640.)));
            v.open_gallery(files, 2, w, cx)?;
            Ok((v.nav.reading().unwrap(), w.window_handle()))
        })??;
        let wait = async |cx: &mut gpui::AsyncApp, index| -> Result<BoundaryHint> {
            let start = Instant::now();
            loop {
                handle.update(cx, |_, w, cx| draw(w, cx))?;
                if let Some(hint) = reader.update(cx, |_, _, cx| {
                    let p = pic(cx, id);
                    (p.index == index
                        && p.presented
                            .as_ref()
                            .is_some_and(|f| f.matches(p) && !f.draws.is_empty()))
                    .then_some(p.boundary)
                })? {
                    return Ok(hint);
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(6),
                    "等待第 {index} 张上屏超时"
                );
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        };
        ensure!(wait(cx, 1).await? == Off);
        handle.update(cx, |_, w, cx| shortcut(w, cx, "right"))?;
        ensure!(matches!(wait(cx, 2).await?, Showing(Last, _)));
        handle.update(cx, |_, w, cx| shortcut(w, cx, "right"))?;
        ensure!(matches!(wait(cx, 0).await?, Showing(First, _)));
        let area = reader.update(cx, |v, _, _| v.chrome.reader.actual)?;
        let center = point(px(area.x + area.w / 2.), px(area.y + area.h / 2.));
        let path = cx.update(|cx| file_key(&pic(cx, id).path));
        let saved = |cx: &mut gpui::AsyncApp| {
            cx.update(|cx| app(cx).config.file_zoom(&path, config::ZoomSlot::Picture))
        };
        handle.update(cx, |_, w, cx| {
            let dy = (1.8 / tab(cx, id).camera_factor()).log2() * 4.6 * 80.;
            w.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy as f32))),
                    ..Default::default()
                }),
                cx,
            );
            draw(w, cx);
        })?;
        ensure!(saved(cx) == Some(1.8), "图集滚轮未记住 180%");
        for cmd in [Cmd::Zoom(1.), Cmd::Fit(false)] {
            handle.update(cx, |_, w, cx| double_click(w, cx, center))?;
            ensure!(
                reader.update(cx, |_, _, cx| tab(cx, id).picture_zoom_active(cmd))?,
                "双击未进入 {cmd:?}"
            );
            ensure!(saved(cx).is_none(), "图集双击到 {cmd:?} 后仍记着 180%");
        }
        let right = point(px(area.x + area.w - 28.), center.y);
        handle.update(cx, |_, w, cx| {
            hover(w, cx, right);
            draw(w, cx);
            click(w, cx, right);
        })?;
        ensure!(wait(cx, 1).await? == Off);
        // 按住时即使已提交了首图，也要等松手才提示；松手时下标可能没有再变。
        let first = point(px(area.x + 20.), px(area.y + area.h + 10.));
        handle.update(cx, |_, w, cx| {
            hover(w, cx, first);
            draw(w, cx);
            press(w, cx, first, MouseButton::Left, 1);
        })?;
        ensure!(wait(cx, 0).await? == Off);
        handle.update(cx, |_, w, cx| release(w, cx, first, 1))?;
        ensure!(matches!(wait(cx, 0).await?, Showing(First, _)));
        ensure!(cx.update(|cx| tab(cx, id).picture_zoom_active(Cmd::Fit(false))));
        reader.update(cx, |_, _, cx| {
            controls::set_pref(cx, |p| p.show_boundary_hint = false)
        })?;
        handle.update(cx, |_, w, cx| {
            draw(w, cx);
            shortcut(w, cx, "left");
        })?;
        ensure!(wait(cx, 2).await? == Off);
        Ok(())
    })
}

/// 关闭后重新建标签和相机，避免把原标签还在显示的画面当成已持久化的倍率。
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn inspect_zoom_reopen_roundtrip() -> Result<()> {
    use DoubleClickReturn::*;
    use std::{cell::RefCell, rc::Rc};
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let png = tmp.path().join("test.png");
        let svg = tmp.path().join("test.svg");
        image::RgbaImage::from_pixel(900, 1200, image::Rgba([30, 130, 150, 255])).save(&png)?;
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="900" height="1200"><rect width="900" height="1200" fill="teal"/></svg>"#,
        )?;
        let handle = reader.update(cx, |_, w, _| w.window_handle())?;
        for path in [&png, &svg] {
            let key = file_key(path);
            let saved = |cx: &mut gpui::AsyncApp| {
                cx.update(|cx| app(cx).config.file_zoom(&key, config::ZoomSlot::Picture))
            };
            let open = async |cx: &mut gpui::AsyncApp| -> Result<TabId> {
                let id = reader.update(cx, |v, w, cx| -> Result<_> {
                    if path == &svg {
                        let file = Rc::new(RefCell::new(TextFile::load(Some(path.clone()))?));
                        v.add_text(file, true, false, None, w, cx);
                    } else {
                        v.add_picture(path.clone(), true, false, None, w, cx);
                    }
                    Ok(v.nav.reading().unwrap())
                })??;
                wait_for_canvas(handle, cx, &[id]).await?;
                Ok(id)
            };
            let close = |cx: &mut gpui::AsyncApp, id| -> Result<()> {
                reader.update(cx, |v, w, cx| v.act(Cmd::Close, w, cx))?;
                ensure!(
                    cx.update(|cx| !app(cx).sessions.contains_key(&id)),
                    "未关图"
                );
                Ok(())
            };
            let inspect = |cx: &mut gpui::AsyncApp| {
                handle.update(cx, |_, w, cx| {
                    draw(w, cx);
                    let size = w.viewport_size();
                    double_click(w, cx, point(size.width / 2., size.height / 2.));
                })
            };
            let mut id = open(cx).await?;
            // None：在实际大小直接关图，不做第二次双击。
            for back in [None, Some(FitWindow), Some(FitWidth), Some(Previous)] {
                let restore = back == Some(Previous);
                let z = if restore { 1.75 } else { 1.8 };
                reader.update(cx, |v, w, cx| {
                    controls::set_pref(cx, |p| p.double_click_return = back.unwrap_or_default());
                    v.act(Cmd::Zoom(z), w, cx);
                })?;
                ensure!(saved(cx) == Some(z), "{path:?} 未记住 {z}");
                inspect(cx)?;
                ensure!(cx.update(|cx| tab(cx, id).picture_zoom_active(Cmd::Zoom(1.))));
                ensure!(saved(cx).is_none(), "{path:?} 实际大小仍记着 {z}");
                if let Some(mode) = back {
                    inspect(cx)?;
                    if restore {
                        ensure!(cx.update(|cx| tab(cx, id).camera_factor() == z));
                    } else {
                        ensure!(cx.update(|cx| {
                            tab(cx, id).picture_zoom_active(Cmd::Fit(mode == FitWidth))
                        }));
                    }
                }
                ensure!(
                    saved(cx) == restore.then_some(z),
                    "{path:?} {back:?} 记录错误"
                );
                ensure!(
                    cx.update(|cx| app(cx).config.pictures.default_zoom_mode
                        == PictureZoomMode::FitWindow)
                );
                close(cx, id)?;
                id = open(cx).await?;
                ensure!(
                    cx.update(|cx| if restore {
                        tab(cx, id).camera_factor() == z
                    } else {
                        tab(cx, id).picture_zoom_active(Cmd::Fit(false))
                    }),
                    "{path:?} {back:?} 重开倍率错误"
                );
            }
            close(cx, id)?;
        }
        Ok(())
    })
}

/// 独立设置窗口和位图标签使用不同实体。通过真实快捷键进入 act，再从设置窗
/// 反向切换；显式图集让翻页顺序不受目录扫描和文件时间戳影响。
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn picture_zoom_roundtrip() -> Result<()> {
    crate::window::native_tests::run(async |reader, cx| {
        let tmp = tempfile::tempdir()?;
        let mut files = Vec::new();
        for name in ["A.png", "B.png", "C.png"] {
            let file = tmp.path().join(name);
            image::RgbaImage::from_pixel(300, 600, image::Rgba([30, 130, 150, 255])).save(&file)?;
            files.push(file.to_string_lossy().into_owned());
        }
        let (one, two, handle) = reader.update(cx, |v, w, cx| -> Result<_> {
            w.resize(size(px(1000.), px(740.)));
            v.open_gallery(files.clone(), 2, w, cx)?;
            let one = v.nav.reading().unwrap();
            v.open_gallery(files, 1, w, cx)?;
            Ok((one, v.nav.reading().unwrap(), w.window_handle()))
        })??;
        let key = |cx: &mut gpui::AsyncApp, k| {
            handle.update(cx, |_, w, cx| {
                draw(w, cx);
                shortcut(w, cx, k);
                draw(w, cx);
            })
        };
        key(cx, "ctrl-1")?;
        ensure!(
            reader.update(cx, |_, _, cx| {
                [one, two]
                    .iter()
                    .all(|id| tab(cx, *id).picture_zoom_active(Cmd::Fit(true)))
            })?,
            "适应宽度未同步到另一个标签"
        );
        show_settings(None, SettingsPage::Reading, None, cx).await;
        let settings = cx
            .update(|cx| {
                cx.windows()
                    .into_iter()
                    .find_map(|h| h.downcast::<SettingsHost>())
            })
            .context("未创建设置窗口")?;
        key(cx, "ctrl-0")?;
        settings.update(cx, |host, _, cx| {
            host.panel.update(cx, |v, cx| -> Result<()> {
                ensure!(
                    v.preferences(cx).pictures.default_zoom_mode == PictureZoomMode::ActualSize
                );
                ensure!(v.closing_bounds().is_none());
                controls::set_pref(cx, |p| p.default_zoom_mode = PictureZoomMode::FitWindow);
                ensure!(
                    [one, two]
                        .iter()
                        .all(|id| tab(cx, *id).picture_zoom_active(Cmd::Fit(false)))
                );
                controls::set_pref(cx, |p| p.zoom_mode_scope = PictureZoomScope::PerImage);
                Ok(())
            })
        })??;
        for (k, cmd) in [
            ("ctrl-0", Cmd::Zoom(1.)),
            ("right", Cmd::Fit(false)),
            ("ctrl-1", Cmd::Fit(true)),
            ("right", Cmd::Fit(false)),
            ("left", Cmd::Fit(true)),
            ("left", Cmd::Zoom(1.)),
        ] {
            key(cx, k)?;
            ensure!(
                reader.update(cx, |_, _, cx| tab(cx, two).picture_zoom_active(cmd))?,
                "按下 {k} 后未恢复 {cmd:?}"
            );
        }
        ensure!(cx.update(|cx| app(cx).config.picture_zoom_modes.len() == 2));
        let path = cx.update(|cx| file_key(&tab(cx, two).path().unwrap()));
        key(cx, "ctrl-=")?;
        let saved = cx
            .update(|cx| app(cx).config.file_zoom(&path, config::ZoomSlot::Picture))
            .context("图片快捷键未记录手动倍率")?;
        ensure!(saved > 1.);
        key(cx, "right")?;
        ensure!(
            cx.update(|cx| {
                let other = tab(cx, two).path().unwrap();
                app(cx)
                    .config
                    .file_zoom(&file_key(&other), config::ZoomSlot::Picture)
                    .is_none()
            }),
            "换图继承的倍率不应写入下一张图片"
        );
        key(cx, "left")?;
        ensure!(cx.update(|cx| (tab(cx, two).camera_target() - saved).abs() < 0.0001));
        key(cx, "ctrl-2")?;
        ensure!(cx.update(|cx| {
            app(cx)
                .config
                .file_zoom(&path, config::ZoomSlot::Picture)
                .is_none()
        }));
        ensure!(reader.update(cx, |_, _, cx| {
            tab(cx, two).picture_zoom_active(Cmd::Fit(false))
        })?);
        // 同文件分栏：发起栏保留临时 1:1 和返回点，另一栏按本图的适宽策略重新投影。
        reader.update(cx, |v, w, cx| {
            controls::set_pref(cx, |p| p.double_click_return = DoubleClickReturn::Previous);
            v.act(Cmd::Fit(true), w, cx);
            v.act(Cmd::Zoom(1.75), w, cx);
            v.activate(one, w, cx);
            v.act(Cmd::Prev, w, cx);
            v.insert_column(one, 1, false, w, cx);
            v.split.as_mut().unwrap().toggle(false);
        })?;
        wait_for_canvas(handle, cx, &[one, two]).await?;
        let both_free = |cx: &mut gpui::AsyncApp| {
            cx.update(|cx| {
                [one, two]
                    .into_iter()
                    .all(|id| pic(cx, id).free_camera() && tab(cx, id).camera_target() == 1.75)
            })
        };
        ensure!(both_free(cx), "同图分栏没有恢复 175%");
        let center = reader.update(cx, |v, _, _| v.split.as_ref().unwrap().rects[1].center())?;
        handle.update(cx, |_, w, cx| double_click(w, cx, center))?;
        ensure!(
            cx.update(|cx| {
                tab(cx, one).picture_zoom_active(Cmd::Zoom(1.))
                    && tab(cx, two).picture_zoom_active(Cmd::Fit(true))
                    && app(cx).config.picture_zoom(&path) == Some(PictureZoomMode::FitWidth)
                    && app(cx).config.pictures.default_zoom_mode == PictureZoomMode::FitWindow
                    && app(cx)
                        .config
                        .file_zoom(&path, config::ZoomSlot::Picture)
                        .is_none()
            }),
            "双击污染单图模式或另一栏仍保留旧倍率"
        );
        handle.update(cx, |_, w, cx| double_click(w, cx, center))?;
        ensure!(both_free(cx), "双击返回时未同步 175%");
        Ok(())
    })
}

/// 造一张带 GPS 的 JPEG，验证从 EXIF 容器、右键捕获、键盘、系统改名到面板回填。
fn geotagged(path: &Path) -> Result<()> {
    use exif::{Field, In, Tag, Value, experimental::Writer};
    let ascii = |s: &str| Value::Ascii(vec![s.as_bytes().to_vec()]);
    let angle = |d: u32| Value::Rational(vec![(d, 1).into(), (30, 1).into(), (0, 1).into()]);
    let fields = [
        (Tag::GPSLatitudeRef, ascii("N")),
        (Tag::GPSLatitude, angle(22)),
        (Tag::GPSLongitudeRef, ascii("E")),
        (Tag::GPSLongitude, angle(114)),
        (Tag::GPSImgDirectionRef, ascii("T")),
        (Tag::GPSImgDirection, Value::Rational(vec![(50, 1).into()])),
        (Tag::Model, ascii("Asako Camera")),
        (Tag::LensModel, ascii("35mm F1.8")),
    ]
    .map(|(tag, value)| Field {
        tag,
        value,
        ifd_num: In::PRIMARY,
    });
    let mut exif = Writer::new();
    for f in &fields {
        exif.push_field(f);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    exif.write(&mut buf, false)?;
    let mut jpg = Vec::new();
    let image = image::RgbImage::from_pixel(400, 600, image::Rgb([38, 87, 121]));
    image::codecs::jpeg::JpegEncoder::new(&mut jpg).encode_image(&image)?;
    let mut bytes = vec![255, 216, 255, 225];
    bytes.extend(((buf.get_ref().len() + 8) as u16).to_be_bytes());
    bytes.extend(b"Exif\0\0");
    bytes.extend(buf.into_inner());
    bytes.extend(&jpg[2..]);
    std::fs::write(path, bytes)?;
    Ok(())
}

async fn rename_pair(reader: WindowHandle<WorkspaceWindow>, cx: &mut gpui::AsyncApp) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let first = tmp.path().join("01.jpg");
    let second = tmp.path().join("02.原图.jpg");
    let new = tmp.path().join("03.新图.jpg");
    geotagged(&first)?;
    geotagged(&second)?;
    let (id, handle) = reader.update(cx, |v, w, cx| {
        w.resize(size(px(1100.), px(840.)));
        v.add_picture(first.clone(), true, true, None, w, cx);
        let id = v.nav.reading().unwrap();
        pic_mut(cx, id).spread = Spread {
            mode: PageLayoutMode::Double,
            cover: false,
            order: SpreadOrder::RightToLeft,
        };
        (id, w.window_handle())
    })?;
    let wait = async |cx: &mut gpui::AsyncApp, condition: fn(&Picture) -> bool| -> Result<()> {
        for _ in 0..160 {
            handle.update(cx, |_, w, cx| draw(w, cx))?;
            if reader.update(cx, |_, _, cx| condition(pic(cx, id)))? {
                return Ok(());
            }
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        anyhow::bail!("等待图片或 EXIF 超时");
    };
    wait(cx, |p| {
        p.files.len() == 2
            && p.visible()
                .iter()
                .all(|k| p.assets.get(k).is_some_and(|a| a.preview.is_some()))
    })
    .await?;
    let texture = reader.update(cx, |v, w, cx| -> Result<_> {
        // RTL 的屏幕左边是序号 2；命中必须使用呈现帧，而非默认的第一张。
        let pt = point(px(330.), px(410.));
        v.bar_menu(
            &MouseDownEvent {
                button: MouseButton::Right,
                position: pt,
                ..Default::default()
            },
            w,
            cx,
        );
        ensure!(
            v.popup.path() == Some(&second),
            "RTL 右键命中 {:?}",
            v.popup.path()
        );
        v.act(Cmd::PictureTool(Tool::Details), w, cx);
        Ok(pic(cx, id).assets[&second].preview.as_ref().unwrap().1.id)
    })??;
    wait(cx, |p| p.location().is_some()).await?;
    ensure!(reader.update(cx, |v, _, cx| v.photo_map.is_none()
        && pic(cx, id).detail_target(id).unwrap().0 == second)?);
    reader.update(cx, |_, _, cx| {
        controls::set_pref(cx, |p| p.map_online_enabled = true)
    })?;
    for _ in 0..6 {
        handle.update(cx, |_, w, cx| draw(w, cx))?;
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
    let camera = |cx: &mut gpui::AsyncApp| {
        reader.update(cx, |v, _, _| v.photo_map.as_ref().unwrap().test_camera())
    };
    let (pt, z, center) = camera(cx)?;
    reader.update(cx, |_, _, cx| {
        let c = &mut state(cx).config;
        c.remember_picture_zoom(file_key(&second), PictureZoomMode::FitWidth);
        c.set_file_zoom(file_key(&second), config::ZoomSlot::Picture, Some(1.25));
        c.set_file_zoom(file_key(&second), config::ZoomSlot::Source, Some(0.85));
    })?;
    handle.update(cx, |_, w, cx| {
        hover(w, cx, pt);
        draw(w, cx);
        w.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: pt,
                delta: ScrollDelta::Lines(point(0., 1.)),
                ..Default::default()
            }),
            cx,
        );
        draw(w, cx);
    })?;
    ensure!(camera(cx)?.1 == z + 1, "地图滚轮未生效");
    handle.update(cx, |_, w, cx| {
        press(w, cx, pt, MouseButton::Left, 1);
        let end = pt + point(px(32.), px(15.));
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: end,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        release(w, cx, end, 1);
        draw(w, cx);
        shortcut(w, cx, "f2");
        draw(w, cx);
    })?;
    ensure!(camera(cx)?.2 != center, "地图拖动未生效");
    reader.update(cx, |v, _, _| -> Result<()> {
        ensure!(
            v.modal == Modal::Rename && &v.field.value[v.field.selected.clone()] == "02.原图",
            "预选错误 {:?}",
            v.modal
        );
        v.field.set("01.jpg");
        Ok(())
    })??;
    handle.update(cx, |_, w, cx| {
        shortcut(w, cx, "enter");
        draw(w, cx);
    })?;
    reader.update(cx, |v, _, _| -> Result<()> {
        ensure!(
            v.modal == Modal::Rename && second.is_file(),
            "冲突应保留输入框"
        );
        v.field.set("03.新图.jpg");
        Ok(())
    })??;
    handle.update(cx, |_, w, cx| {
        shortcut(w, cx, "enter");
        draw(w, cx);
    })?;
    wait(cx, |p| p.scan.is_none() && p.location().is_some()).await?;
    ensure!(reader.update(cx, |v, _, cx| {
        let p = pic(cx, id);
        matches!(v.modal, Modal::PictureMenu(Tool::Details, _))
            && p.detail_target(id).unwrap().0 == new
            && p.path == first
            && p.files[1] == new
            && p.assets[&new].preview.as_ref().unwrap().1.id == texture
    })?);
    ensure!(new.is_file() && !second.exists() && first.is_file());
    ensure!(
        cx.update(|cx| {
            let c = &app(cx).config;
            c.picture_zoom(&file_key(&new)) == Some(PictureZoomMode::FitWidth)
                && c.file_zoom(&file_key(&new), config::ZoomSlot::Picture) == Some(1.25)
                && c.file_zoom(&file_key(&new), config::ZoomSlot::Source) == Some(0.85)
                && !c
                    .picture_zoom_modes
                    .iter()
                    .any(|m| m.path == file_key(&second))
        }),
        "F2 未整条迁移缩放记录"
    );
    // 关闭地图授权后，当前窗口也必须立即卸载地图与排队票据。
    reader.update(cx, |_, _, cx| {
        controls::set_pref(cx, |p| p.map_online_enabled = false)
    })?;
    handle.update(cx, |_, w, cx| {
        draw(w, cx);
        shortcut(w, cx, "escape");
        draw(w, cx);
    })?;
    ensure!(reader.update(cx, |v, _, _| v.photo_map.is_none())?);
    let table = tmp.path().join("测试.csv");
    std::fs::write(&table, "a,b\n1,2\n")?;
    let file = std::rc::Rc::new(std::cell::RefCell::new(TextFile::load(Some(table))?));
    reader.update(cx, |v, w, cx| v.add_text(file, true, false, None, w, cx))?;
    handle.update(cx, |_, w, cx| {
        draw(w, cx);
        shortcut(w, cx, "f2");
        draw(w, cx);
    })?;
    ensure!(
        reader.update(cx, |v, _, _| v.modal == Modal::Rename)?,
        "表格文档级 F2"
    );
    handle.update(cx, |_, w, cx| {
        shortcut(w, cx, "escape");
        draw(w, cx);
        shortcut(w, cx, "right");
        draw(w, cx);
        shortcut(w, cx, "f2");
        draw(w, cx);
    })?;
    ensure!(
        reader.update(cx, |v, _, cx| v.modal == Modal::None
            && tab(cx, v.nav.reading().unwrap())
                .text()
                .unwrap()
                .structured
                .draft
                .is_some())?,
        "聚焦单元格 F2"
    );
    Ok(())
}
#[test]
#[ignore = "需独立的 Windows GPUI 消息循环"]
fn rename_map_roundtrip() -> Result<()> {
    crate::window::native_tests::run(rename_pair)
}
