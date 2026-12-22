//! AsakoView 原生入口。窗口只存标签 id 与交互态；工作线程和纹理都不绑定 HWND。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
mod anim;
mod annotations;
mod app_state;
#[cfg(windows)]
mod autostart;
mod canvas;
mod icons;
mod ink;
mod input;
mod mods;
mod motion;
mod overlays;
mod rail;
#[cfg(windows)]
mod shortcut;
mod sidebar;
mod smoke;
mod tabbar;
mod theme;
#[cfg(windows)]
mod tray;
mod welcome;
mod window;

use app_state::*;
use asako_core::{
    config::{AppConfig, BarPolicy, Bookmark},
    tile::*,
    viewport::*,
    *,
};
use asako_pdf::PdfEngine;
use gpui::{
    App, Bounds, Context, CursorStyle, Div, FontWeight, MouseButton, Pixels, Point, RenderImage,
    Window, div, point, prelude::*, px, rgb, rgba, size,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use theme::*;
use window::*;

fn main() -> anyhow::Result<()> {
    let mut test = false;
    let mut minimized = false;
    let mut paths = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "--smoke" {
            test = true;
        } else if arg == "--minimized" {
            minimized = true;
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if test && paths.is_empty() {
        paths = vec![
            r"E:\学习\世界戏剧史-上-第10版-文本化.pdf".into(),
            r"E:\学习\小书柜\马工程管理学（课本）.pdf".into(),
        ];
    }
    // 隔离在入口完成：所有冒烟会话（包括拆窗）从一开始就只知道临时路径。
    let sandbox = if test {
        let dir = tempfile::tempdir()?;
        for (i, path) in paths.iter_mut().enumerate() {
            let file = dir.path().join(format!("{i}-{}.pdf", filename(path)));
            std::fs::copy(&*path, &file)?;
            *path = file;
        }
        Some(dir)
    } else {
        None
    };
    let smoke_settings = sandbox.as_ref().map(|d| d.path().join("settings.toml"));
    let writer_path = smoke_settings.clone();
    let ok = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = ok.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx| {
            cx.set_global(AppState::new(test));
            if let Some(path) = writer_path {
                state(cx).smoke_writer(path);
            }
            annotations::observe_writes(cx);
            cx.on_app_quit(|cx| {
                AppState::shutdown(cx);
                std::future::ready(())
            })
            .detach();
            #[cfg(windows)]
            if !test {
                if let Err(e) = autostart::read(&mut state(cx).config) {
                    state(cx)
                        .warning
                        .get_or_insert_with(|| format!("无法读取开机启动项：{e}"));
                }
                match tray::install(cx) {
                    Ok(tray) => state(cx).tray = Some(tray),
                    Err(e) if minimized => {
                        // 静默启动没有可用的唤醒入口时，不留下找不到的后台进程。
                        eprintln!("{e}");
                        cx.quit();
                        return;
                    }
                    Err(e) => {
                        state(cx).warning.get_or_insert_with(|| e.to_string());
                    }
                }
            }
            mods::reload(cx);
            let restoring = paths.is_empty();
            let startup = app(cx).config.startup(paths);
            let open = open_window(None, None, minimized && cfg!(windows), cx);
            cx.spawn(async move |cx| match open.await {
                Ok(handle) => {
                    let _ = handle.update(cx, |this, w, cx| {
                        this.load_tabs(startup.files, restoring.then_some(startup.active), w, cx);
                        if test {
                            smoke::run(w, cx, done);
                        }
                    });
                }
                Err(e) => {
                    eprintln!("窗口创建失败：{e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    anyhow::ensure!(!test || ok.get(), "未完成隐藏真书验证");
    if let Some(path) = smoke_settings {
        smoke::verify_exit(&path)?;
    }
    Ok(())
}
