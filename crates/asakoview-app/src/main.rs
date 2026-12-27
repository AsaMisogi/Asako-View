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
mod chrome_layout;
mod compat;
mod components;
mod diagnostics;
mod ebook;
mod encoding_menu;
mod updates;
use encoding_menu::EncodingMode;
mod extensions;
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
mod jumps;
mod markdown_media;
mod market;
mod mods;
mod motion;
mod overlays;
mod pdf_edit;
mod pdf_source_view;
mod picture;
mod presentation;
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
#[cfg(windows)]
mod web_login;
#[cfg(windows)]
mod webhost;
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
    // 成功转交不需要语言或配置。仅安装命令、启动错误按需读语言，首窗由 AppState 独占完整读取。
    i18n::apply(config::Language::System);
    // 安装器只调用白名单注册/卸载操作，不能启动窗口、加载插件或转交给另一个版本。
    #[cfg(windows)]
    if associations::setup()? {
        return Ok(());
    }
    let mut test = false;
    let mut text_test = false;
    let mut extensions_test = false;
    let mut image_test = false;
    let mut strip_test = false;
    let mut deck_test = false;
    let mut safe = false;
    let mut minimized = false;
    let mut intent = routing::Intent::Open;
    let mut paths = Vec::new();
    let mut args = std::env::args_os().skip(1);
    // 冒烟参数无论出现在命令行何处，错误提示都不读取真实配置。
    let smoke = || {
        std::env::args_os().skip(1).any(|arg| {
            matches!(
                arg.to_str(),
                Some(
                    "--smoke-extensions"
                        | "--smoke"
                        | "--smoke-image"
                        | "--smoke-strip"
                        | "--smoke-text"
                        | "--smoke-presentation"
                )
            )
        })
    };
    let startup_tr = |key| {
        if smoke() {
            tr(key)
        } else {
            i18n::startup_tr(key)
        }
    };
    while let Some(arg) = args.next() {
        if arg == "--edit-image" {
            intent = routing::Intent::Edit;
        } else if arg == "--batch-edit" {
            intent = routing::Intent::Batch;
        } else if arg == "--batch-edit-list" {
            intent = routing::Intent::Batch;
            let list = args
                .next()
                .ok_or_else(|| anyhow::anyhow!(startup_tr("缺少图片清单")))?;
            match read_batch(Path::new(&list), startup_tr) {
                Ok(items) => paths.extend(items),
                Err(e) => {
                    #[cfg(windows)]
                    if !smoke() {
                        i18n::startup_language();
                        instance::alert(&e);
                    }
                    return Err(e);
                }
            }
        } else if arg == "--smoke-extensions" {
            test = true;
            extensions_test = true;
        } else if arg == "--smoke-presentation" {
            test = true;
            deck_test = true;
        } else if arg == "--smoke-image" || arg == "--smoke-strip" {
            test = true;
            image_test = true;
            strip_test = arg == "--smoke-strip";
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
            let err = anyhow::anyhow!(startup_tr("批量导出只接受支持的图片格式"));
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
                i18n::startup_language();
                instance::alert(&error);
                return Err(error);
            }
        }
    };
    if extensions_test {
        anyhow::ensure!(
            !deck_test && !image_test && !text_test && paths.is_empty(),
            "--smoke-extensions"
        );
    } else if deck_test {
        anyhow::ensure!(
            !image_test
                && !text_test
                && paths.len() == 1
                && DocumentKind::from_path(&paths[0]) == Some(DocumentKind::Presentation),
            "--smoke-presentation <至少两页且有备注的演示文稿>"
        );
    } else if image_test {
        anyhow::ensure!(
            !strip_test || paths.len() >= 8,
            "--smoke-strip 需至少 8 张图片"
        );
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
            let file = if text_test || image_test || deck_test {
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
        if extensions_test {
            extensions::smoke::prepare(dir.path())?;
        } else if image_test {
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
            }
            if image_test {
                // 复制文件可能保留原始 mtime；测试用文件名前缀保证大图始终排第一。
                state(cx).config.pictures.sort = asakoview_core::config::PictureSort::Name;
            }
            cx.on_window_closed(tabbar::window_closed).detach();
            state(cx).safe_mode = safe;
            state(cx).extensions_test = extensions_test;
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
            #[cfg(windows)]
            if let Some(root) = app(cx).data_dir.clone() {
                cx.background_spawn(async move { web_login::sweep(&root) })
                    .detach();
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
                            if !safe {
                                updates::startup(cx);
                            }
                        }
                        if extensions_test {
                            extensions::smoke::run(w, cx, done);
                        } else if deck_test {
                            smoke::deck_run(w, cx, done);
                        } else if strip_test {
                            smoke::strip::run(w, cx, done);
                        } else if image_test {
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
    if !extensions_test
        && !text_test
        && !image_test
        && !deck_test
        && let Some(path) = smoke_settings
    {
        smoke::verify_exit(&path)?;
    }
    Ok(())
}

fn read_batch(
    path: &Path,
    startup_tr: impl Fn(&'static str) -> &'static str,
) -> anyhow::Result<Vec<PathBuf>> {
    use std::io::{BufRead, BufReader};
    let candidate = storage::batch_candidate(path) && path.symlink_metadata()?.is_file();
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(windows)]
    if candidate {
        use std::os::windows::fs::OpenOptionsExt;
        // 读取期间不共享写入/删除，按同一已验证句柄标记删除，避免换名后误删其他文件。
        options
            .access_mode(0x80000000 | 0x10000)
            .share_mode(1)
            .custom_flags(0x00200000);
    }
    let file = options.open(path)?;
    let mut own = false;
    let mut paths = Vec::new();
    for (i, line) in BufReader::new(&file).lines().enumerate() {
        let line = line?;
        if i == 0 && line == storage::BATCH_HEADER {
            own = candidate;
            continue;
        }
        let p = PathBuf::from(line.trim());
        if p.as_os_str().is_empty() {
            continue;
        }
        anyhow::ensure!(
            (!own || p.is_absolute())
                && (DocumentKind::from_path(&p) == Some(DocumentKind::Image)
                    || p.extension().is_some_and(|x| x.eq_ignore_ascii_case("svg"))),
            startup_tr("批量导出只接受支持的图片格式")
        );
        paths.push(p);
    }
    anyhow::ensure!(!paths.is_empty(), startup_tr("缺少图片清单"));
    // 旧版 DLL 与手工清单没有专用头，只读不删。
    if own {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetFileInformationByHandle(
                    handle: *mut std::ffi::c_void,
                    class: u32,
                    data: *const u8,
                    size: u32,
                ) -> i32;
            }
            // FileDispositionInfo = 4；FILE_DISPOSITION_INFO 仅含一个 BOOLEAN。
            if unsafe { SetFileInformationByHandle(file.as_raw_handle(), 4, &1, 1) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(not(windows))]
        std::fs::remove_file(path)?;
    }
    Ok(paths)
}

#[test]
fn shell_handoff_only_cleans_verified_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let files = [dir.path().join("甲.png"), dir.path().join("乙.jpg")];
    let launch_failure = storage::batch_file(&files)?;
    let path = launch_failure.path().to_owned();
    drop(launch_failure);
    assert!(!path.exists());
    let list = storage::batch_file(&files)?;
    let path = list.path().to_owned();
    assert!(storage::batch_candidate(&path));
    list.handoff();
    assert_eq!(read_batch(&path, tr)?, files);
    assert!(!path.exists());
    let old = dir.path().join("asakoview-batch-1-2.txt");
    std::fs::write(&old, files[0].to_str().unwrap())?;
    assert_eq!(read_batch(&old, tr)?, files[..1]);
    assert!(old.exists());
    std::fs::write(&old, "oops.exe")?;
    assert!(read_batch(&old, tr).is_err() && old.exists());
    Ok(())
}
