//! AsakoView 原生入口。窗口只存标签 id 与交互态；工作线程和纹理都不绑定 HWND。
mod annotations;
mod app_state;
mod canvas;
mod ink;
mod input;
mod mods;
mod overlays;
#[cfg(windows)]
mod shortcut;
mod sidebar;
mod smoke;
mod tabbar;
mod theme;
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
    let mut args = std::env::args_os().skip(1).peekable();
    let test = args.peek().is_some_and(|s| s == "--smoke");
    if test {
        args.next();
    }
    let mut paths: Vec<_> = args.map(PathBuf::from).collect();
    if test && paths.is_empty() {
        paths = vec![
            r"E:\学习\世界戏剧史-上-第10版-文本化.pdf".into(),
            r"E:\学习\小书柜\马工程管理学（课本）.pdf".into(),
        ];
    }
    // 隔离在入口完成：所有冒烟会话（包括拆窗）从一开始就只知道临时路径。
    let _sandbox = if test {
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
    let ok = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = ok.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx| {
            cx.set_global(AppState::new(test));
            mods::reload(cx);
            let open = open_window(None, None, cx);
            cx.spawn(async move |cx| match open.await {
                Ok(handle) => {
                    let _ = handle.update(cx, |this, w, cx| {
                        this.load(paths, w, cx);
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
    anyhow::ensure!(!test || ok.get(), "未完成真书双窗验证");
    Ok(())
}
