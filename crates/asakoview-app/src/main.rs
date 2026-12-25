//! AsakoView 原生入口。窗口只存标签 id 与交互态；工作线程和纹理都不绑定 HWND。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#[macro_use]
mod i18n;
use i18n::tr;
mod anim;
mod annotations;
mod app_state;
mod associations;
#[cfg(windows)]
mod autostart;
mod backup;
mod canvas;
mod compat;
mod components;
mod ebook;
mod encoding_menu;
mod updates;
use encoding_menu::EncodingMode;
mod favorites;
mod find;
mod flow_rail;
mod flow_scroll;
mod font_index;
mod frame;
mod icons;
mod ink;
mod input;
#[cfg(windows)]
mod instance;
mod market;
mod mods;
mod motion;
mod overlays;
mod pdf_source_view;
mod picture;
mod rail;
mod routing;
mod save;
mod scroll;
#[cfg(windows)]
mod shortcut;
mod sidebar;
mod smoke;
mod split;
mod syntax_theme;
mod tabbar;
mod text_editor;
mod text_session;
mod text_view;
mod theme;
mod tree;
use save::ClosePlan;
use text_session::*;
#[cfg(windows)]
mod tray;
mod welcome;
mod window;
mod workspaces;

use app_state::*;
use asakoview_core::{
    config::{AppConfig, BarPolicy, Bookmark, WindowPrefs},
    tile::*,
    viewport::*,
    *,
};
use asakoview_pdf::PdfEngine;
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

/// 命令行优先；环境变量使用系统路径列表分隔符（Windows 为分号）。
fn smoke_samples(mut paths: Vec<PathBuf>, text: bool) -> anyhow::Result<Vec<PathBuf>> {
    let (var, defaults, usage) = if text {
        (
            "ASAKOVIEW_SMOKE_TEXT",
            ["samples/reading.md", "samples/first.pdf"],
            "--smoke-text <含“文学”的 Markdown 长文> <至少 14 页的 PDF>",
        )
    } else {
        (
            "ASAKOVIEW_SMOKE_PDFS",
            ["samples/first.pdf", "samples/second.pdf"],
            "--smoke <第一本长篇 PDF> <第二本长篇 PDF>",
        )
    };
    if paths.is_empty() {
        paths = std::env::var_os(var).map_or_else(
            || defaults.map(PathBuf::from).to_vec(),
            |list| std::env::split_paths(&list).collect(),
        );
    }
    let first = if text {
        DocumentKind::Markdown
    } else {
        DocumentKind::Pdf
    };
    anyhow::ensure!(
        paths.len() == 2
            && paths.iter().all(|p| p.is_file())
            && DocumentKind::from_path(&paths[0]) == Some(first)
            && DocumentKind::from_path(&paths[1]) == Some(DocumentKind::Pdf),
        "测试样本缺失或格式不符。用法：asako-view {usage}。也可设置 {var} 或放置 {}、{}",
        defaults[0],
        defaults[1]
    );
    Ok(paths)
}

fn main() -> anyhow::Result<()> {
    if asakoview_update::run_helper()? {
        return Ok(());
    }
    // 优先读取用户已保存的语言设置，避免安装器升级注册关联与右键菜单时将自选语言重置回系统语言。
    let saved_lang = asakoview_core::storage::data_dir()
        .ok()
        .and_then(|dir| std::fs::read_to_string(dir.join("settings.toml")).ok())
        .and_then(|s| toml::from_str::<asakoview_core::config::AppConfig>(&s).ok())
        .map(|c| c.language)
        .unwrap_or(asakoview_core::config::Language::System);
    i18n::apply(saved_lang);
    // 安装器只调用白名单注册/卸载操作，不能启动窗口、加载插件或转交给另一个版本。
    #[cfg(windows)]
    if associations::setup()? {
        return Ok(());
    }
    let mut test = false;
    let mut text_test = false;
    let mut image_test = false;
    let mut safe = false;
    let mut minimized = false;
    let mut intent = routing::Intent::Open;
    let mut paths = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--edit-image" {
            intent = routing::Intent::Edit;
        } else if arg == "--batch-edit" {
            intent = routing::Intent::Batch;
        } else if arg == "--batch-edit-list" {
            // 配合 Windows 11 右键扩展突破 CreateProcessW 32K 命令行限制，读完即删临时清单。
            intent = routing::Intent::Batch;
            if let Some(list_path) = args.next() {
                let list_path = PathBuf::from(list_path);
                if let Ok(content) = std::fs::read_to_string(&list_path) {
                    for line in content.lines() {
                        let line = line.trim();
                        if !line.is_empty() {
                            paths.push(PathBuf::from(line));
                        }
                    }
                }
                let _ = std::fs::remove_file(&list_path);
            }
        } else if arg == "--smoke-image" {
            test = true;
            image_test = true;
        } else if arg == "--smoke-text" {
            test = true;
            text_test = true;
        } else if arg == "--safe-mode" {
            safe = true;
        } else if arg == "--smoke" {
            test = true;
        } else if arg == "--minimized" {
            minimized = true;
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if intent != routing::Intent::Open {
        let valid = !paths.is_empty()
            && paths.iter().all(|p| {
                DocumentKind::from_path(p) == Some(DocumentKind::Image)
                    || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            });
        if !valid {
            let err = anyhow::anyhow!(tr("批量导出只接受支持的图片格式"));
            #[cfg(windows)]
            if !test {
                instance::alert(&err);
            }
            return Err(err);
        }
    }
    let (sender, incoming) = async_channel::unbounded();
    #[cfg(windows)]
    let _instance = if test {
        None
    } else {
        match instance::acquire(&paths, intent, minimized, safe, sender) {
            Ok(Some(owner)) => Some(owner),
            Ok(None) => return Ok(()),
            Err(error) => {
                instance::alert(&error);
                return Err(error);
            }
        }
    };
    if image_test {
        anyhow::ensure!(
            !text_test
                && paths.len() >= 2
                && paths
                    .iter()
                    .all(|p| DocumentKind::from_path(p) == Some(DocumentKind::Image)),
            "--smoke-image 后至少传两张图片，第一张长边应超过 2300 像素"
        );
    } else if test {
        paths = smoke_samples(paths, text_test)?;
    }
    // 隔离在入口完成：所有冒烟会话（包括拆窗）从一开始就只知道临时路径。
    let sandbox = if test {
        let dir = tempfile::tempdir()?;
        for (i, path) in paths.iter_mut().enumerate() {
            let file = if text_test || image_test {
                dir.path().join(format!(
                    "{i}-{}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ))
            } else {
                dir.path().join(format!("{i}-{}.pdf", filename(path)))
            };
            std::fs::copy(&*path, &file)?;
            *path = file;
        }
        if image_test {
            // 同目录的其余测试图由真实扫描通道发现，不另建标签。
            paths.truncate(1);
        } else if text_test {
            let json = dir.path().join("文档.json");
            std::fs::write(&json, r#"{"标题":"书","a":[1,2]}"#)?;
            let md = dir
                .path()
                .join("用于验证标签栏文件名过长也不会挤掉修改标记的共享样本.md");
            std::fs::write(&md, include_str!("../tests/reading.md"))?;
            paths.extend([json, md.clone(), md]);
            let plugin = dir.path().join("plugins/session-test");
            std::fs::create_dir_all(&plugin)?;
            std::fs::write(
                plugin.join("plugin.toml"),
                r#"
id="session-test"
name="会话测试"
version="1"
entry="main.rhai"
[hooks]
on_open_document="opened"
on_mode_change="switched"
on_save_document="saved"
[[commands]]
id="edit"
title="编辑"
entry="change"
placement=["palette"]
"#,
            )?;
            std::fs::write(
                plugin.join("main.rhai"),
                include_str!("../tests/session.rhai"),
            )?;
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
            if !test
                && matches!(intent, routing::Intent::Edit | routing::Intent::Batch)
                && let Some(path) = paths.first()
            {
                picture::prepare_edit(path, cx);
            }
            cx.set_global(AppState::new(test));
            if test {
                // 冒烟断言使用固定语言，不受 CI 机器系统语言影响。
                i18n::apply(asakoview_core::config::Language::ZhHans);
            } else {
                i18n::apply(app(cx).config.language);
            }
            if image_test {
                // 复制文件可能保留原始 mtime；测试用文件名前缀保证大图始终排第一。
                state(cx).config.pictures.sort = asakoview_core::config::PictureSort::Name;
            }
            cx.on_window_closed(tabbar::window_closed).detach();
            state(cx).safe_mode = safe;
            if let Some(path) = writer_path {
                state(cx).smoke_writer(path);
            }
            AppState::observe_writers(cx);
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
                        .get_or_insert_with(|| trf!("无法读取开机启动项：{e}", [e]));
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
            let open = open_window(None, None, minimized && cfg!(windows), cx);
            cx.spawn(async move |cx| match open.await {
                Ok(handle) => {
                    let _ = handle.update(cx, |this, w, cx| {
                        if test {
                            this.load_tabs(paths, None, w, cx);
                        } else {
                            routing::start(handle, paths, intent, minimized, incoming, cx);
                            asakoview_update::started();
                            if !safe && app(cx).config.check_updates {
                                updates::startup(cx);
                            }
                        }
                        if image_test {
                            smoke::image_run(w, cx, done);
                        } else if text_test {
                            smoke::text_run(w, cx, done);
                        } else if test {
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
    if !text_test
        && !image_test
        && let Some(path) = smoke_settings
    {
        smoke::verify_exit(&path)?;
    }
    Ok(())
}
