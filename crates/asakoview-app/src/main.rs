//! AsakoView 原生入口。窗口只存标签 id 与交互态；工作线程和纹理都不绑定 HWND。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
// GPUI 的链式构造不能直接在 .when 上加 cfg。此宏在正式版只生成恒等闭包，
// 连探针下标、条件、闭包捕获及其依赖的类型都不进入编译单元。
macro_rules! smoke_ui {
    ($condition:expr, $decorate:expr $(,)?) => {
        |element| {
            #[cfg(feature = "smoke")]
            let element = element.when($condition, $decorate);
            element
        }
    };
}

#[macro_use]
mod i18n;
use i18n::tr;
mod a11y;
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
mod book_position;
mod document_preview;
mod export;
mod extensions;
mod favorites;
mod find;
mod flow_notes;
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
mod keymap;
mod markdown_media;
mod market;
mod mermaid_host;
mod mods;
mod motion;
mod overlays;
mod paper;
use config::{PaperChoice, PaperId, PaperPreset};
use paper::{PaperKey, reading_theme};
mod pdf_edit;
mod pdf_source_view;
mod picture;
mod presentation;
mod printing;
mod rail;
mod rename;
mod routing;
mod save;
mod scroll;
mod search_input;
use search_input::SearchTarget;
#[cfg(windows)]
mod shortcut;
mod sidebar;
#[cfg(feature = "smoke")]
mod smoke;
mod split;
mod syntax_theme;
mod tabbar;
#[cfg(any(test, feature = "smoke"))]
mod test_input;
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
mod zoom_policy;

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

// 只写固定分类，不截取 panic 原文：Rust 的越界消息和 unwrap 错误可能内嵌用户正文。
fn panic_summary(message: &str) -> &'static str {
    if message.contains("char boundary") {
        "invalid UTF-8 boundary"
    } else if message.contains("out of bounds") || message.contains("slice index") {
        "index out of bounds"
    } else if message.contains("overflow") {
        "arithmetic overflow"
    } else if message.contains("unwrap()") {
        "unwrap failed"
    } else if message.contains("borrowed") {
        "borrow conflict"
    } else if message.contains("assertion") {
        "assertion failed"
    } else {
        "panic (details redacted)"
    }
}
#[test]
fn find_crash_summary_redacts_document_data() {
    assert_eq!(
        panic_summary("byte index 1 is not a char boundary; it is inside '书' of `我的书`"),
        "invalid UTF-8 boundary"
    );
    assert_eq!(
        panic_summary("我的书：私人批注"),
        "panic (details redacted)"
    );
}

/// Rust panic 钩子看不到 PDFium、DirectWrite 或显示驱动里的未处理异常。
/// 只在进程顶层记录一次；不接管正常的 SEH 探测，也绝不尝试从错误处继续。
#[cfg(windows)]
mod native_crash {
    use std::{
        fs::{File, OpenOptions},
        io::Write,
        os::windows::io::AsRawHandle,
        path::Path,
        sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
        },
    };
    use windows_sys::Win32::{
        Foundation::FILETIME,
        Storage::FileSystem::WriteFile,
        System::{
            Diagnostics::Debug::*,
            Memory::{MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery},
            ProcessStatus::K32GetModuleBaseNameW,
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::{GetCurrentProcess, SetThreadStackGuarantee},
        },
    };
    static FILE: OnceLock<File> = OnceLock::new();
    static PREVIOUS: OnceLock<LPTOP_LEVEL_EXCEPTION_FILTER> = OnceLock::new();
    static BUSY: AtomicBool = AtomicBool::new(false);

    pub(super) fn install(path: &Path) {
        // 健康时打开追加句柄；异常现场不访问路径、不申请堆内存、不获取日志锁。
        let Ok(file) = OpenOptions::new().create(true).append(true).open(path) else {
            return;
        };
        if FILE.set(file).is_err() {
            return;
        }
        // SAFETY：过滤器与文件均存活到进程结束。为 UI 线程的栈溢出处理保留余量。
        unsafe {
            let mut reserve = 64 * 1024;
            SetThreadStackGuarantee(&mut reserve);
            let _ = PREVIOUS.set(SetUnhandledExceptionFilter(Some(filter)));
        }
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        if BUSY.swap(true, Ordering::Relaxed) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // SAFETY：系统在回调期间提供有效异常记录；不解引用故障地址或访问栈内容。
        unsafe {
            if let Some(record) = info.as_ref().and_then(|p| p.ExceptionRecord.as_ref())
                && let Some(file) = FILE.get()
            {
                append(file, record);
            }
            let result = if let Some(Some(previous)) = PREVIOUS.get() {
                previous(info)
            } else {
                EXCEPTION_CONTINUE_SEARCH
            };
            BUSY.store(false, Ordering::Relaxed);
            result
        }
    }

    fn append(file: &File, record: &EXCEPTION_RECORD) {
        let mut time = FILETIME::default();
        let mut memory = MEMORY_BASIC_INFORMATION::default();
        let mut name = [0u16; 260];
        let mut offset = 0usize;
        let address = record.ExceptionAddress;
        // SAFETY：VirtualQuery 只查询映像映射；取 basename 而不是完整路径。
        // 无法识别的地址不落原始指针，不把私人内存的地址误报为模块偏移。
        let len = unsafe {
            GetSystemTimeAsFileTime(&mut time);
            if VirtualQuery(address, &mut memory, size_of::<MEMORY_BASIC_INFORMATION>()) != 0
                && memory.Type == MEM_IMAGE
            {
                offset = (address as usize).saturating_sub(memory.AllocationBase as usize);
                K32GetModuleBaseNameW(
                    GetCurrentProcess(),
                    memory.AllocationBase,
                    name.as_mut_ptr(),
                    name.len() as u32,
                ) as usize
            } else {
                0
            }
        };
        let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        let ms = (ticks / 10000).saturating_sub(11644473600000);
        // 定长缓冲一次写完。模块名不接受控制字符、冒号或分隔符，不能伪造另一行。
        let mut line = [0u8; 1024];
        let mut out = &mut line[..];
        let _ = write!(
            out,
            "{ms} UTC-ms SEH 0x{:08X} module=",
            record.ExceptionCode as u32
        );
        if let Some(base) = name.get(..len).filter(|s| {
            !s.is_empty()
                && len < name.len()
                && !s.iter().any(|&c| c < 32 || matches!(c, 47 | 58 | 92))
        }) {
            for c in char::decode_utf16(base.iter().copied()) {
                let _ = write!(out, "{}", c.unwrap_or(char::REPLACEMENT_CHARACTER));
            }
        } else {
            let _ = out.write_all(b"unknown");
        }
        let _ = writeln!(out, " RVA=0x{offset:X}");
        let remaining = out.len();
        let mut written = 0;
        // SAFETY：同步追加；缓冲区和写入长度变量在调用期间有效。
        unsafe {
            WriteFile(
                file.as_raw_handle(),
                line.as_ptr(),
                (line.len() - remaining) as u32,
                &mut written,
                std::ptr::null_mut(),
            );
        }
    }

    #[test]
    #[ignore = "进程级钩子；在独立测试进程中验证注册、回调和移交，不触发真实崩溃"]
    fn registered_native_filter() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("crash.log");
        // 用独立进程的合成记录走 Windows 已注册的回调，避免引发系统错误报告。
        let old = unsafe { SetUnhandledExceptionFilter(None) };
        install(&path);
        let registered = unsafe { SetUnhandledExceptionFilter(old) }.unwrap();
        let mut record = EXCEPTION_RECORD {
            ExceptionAddress: VirtualQuery as *const () as *mut _,
            ExceptionCode: 0xc0000005_u32 as i32,
            ..Default::default()
        };
        let info = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: std::ptr::null_mut(),
        };
        assert_eq!(unsafe { registered(&info) }, EXCEPTION_CONTINUE_SEARCH);
        let log = std::fs::read_to_string(path)?;
        assert!(
            log.to_ascii_lowercase().contains(".dll rva=0x") && !log.contains(['/', '\\', ':'])
        );
        Ok(())
    }

    #[test]
    fn native_record_is_append_only_and_path_free() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("crash.log");
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let record = EXCEPTION_RECORD {
            ExceptionAddress: filter as *const () as *mut _,
            ExceptionCode: 0xc0000005_u32 as i32,
            ..Default::default()
        };
        append(&file, &record);
        append(
            &file,
            &EXCEPTION_RECORD {
                ExceptionCode: 0xc00000fd_u32 as i32,
                ..Default::default()
            },
        );
        let log = std::fs::read_to_string(path)?;
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains(" UTC-ms SEH 0xC0000005 module=") && log.contains(".exe RVA=0x"));
        assert!(log.contains("0xC00000FD module=unknown RVA=0x0"));
        assert!(!log.contains(['/', '\\', ':']));
        Ok(())
    }
}

fn install_crash_log(root: PathBuf) {
    use std::io::Write;
    let previous = std::panic::take_hook();
    let path = root.join("crash.log");
    #[cfg(windows)]
    native_crash::install(&path);
    std::panic::set_hook(Box::new(move |info| {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let summary = panic_summary(info.payload_as_str().unwrap_or_default());
        if let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let location = info.location().map(|l| l.to_string()).unwrap_or_default();
            let _ = writeln!(
                log,
                "{} UTC-ms {:?} {}: {}",
                time.as_millis(),
                std::thread::current().id(),
                location,
                summary
            );
        }
        previous(info);
    }));
}

fn main() -> anyhow::Result<()> {
    // 在维护命令、清单消费和单例转交之前拦截保留参数。正式版不携带场景名表，
    // 也不会把测试样本当作要打开的用户文件。保留带目录的同名普通文件路径。
    #[cfg(not(feature = "smoke"))]
    if std::env::args_os().skip(1).any(|arg| {
        arg.to_str()
            .is_some_and(|s| s == "--smoke" || s.starts_with("--smoke-"))
    }) {
        #[cfg(windows)]
        unsafe {
            // GUI 子系统默认没有控制台。命令行调用时附着父控制台；重定向时保留原 stderr。
            use windows_sys::Win32::System::Console::*;
            if GetStdHandle(STD_ERROR_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
        anyhow::bail!("正式版不含自动化测试入口，请使用启用 smoke 功能的测试构建");
    }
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
    #[cfg(feature = "smoke")]
    let mode = std::env::args_os()
        .skip(1)
        .find_map(|a| smoke::launch::Mode::parse(&a));
    #[cfg(feature = "smoke")]
    let isolated = mode.is_some();
    #[cfg(not(feature = "smoke"))]
    let isolated = false;
    let mut safe = false;
    let mut minimized = false;
    let mut intent = routing::Intent::Open;
    let mut paths = Vec::new();
    let mut args = std::env::args_os().skip(1);
    let startup_tr = |key| {
        if isolated {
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
                    if !isolated {
                        i18n::startup_language();
                        instance::alert(&e);
                    }
                    return Err(e);
                }
            }
        } else if arg == "--safe-mode" {
            safe = true;
        } else if arg == "--minimized" {
            minimized = true;
        } else {
            #[cfg(feature = "smoke")]
            if let Some(selected) = smoke::launch::Mode::parse(&arg) {
                anyhow::ensure!(Some(selected) == mode, "一次只能运行一种冒烟场景");
                continue;
            }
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
            if !isolated {
                instance::alert(&err);
            }
            return Err(err);
        }
    }
    let (sender, incoming) = async_channel::unbounded();
    #[cfg(windows)]
    let _instance = if isolated {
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
    #[cfg(feature = "smoke")]
    let (paths, session) = match mode {
        Some(mode) => {
            let (paths, session) = mode.prepare(paths)?;
            (paths, Some(std::rc::Rc::new(session)))
        }
        None => (paths, None),
    };
    #[cfg(feature = "smoke")]
    let launch = session.clone();
    gpui_platform::application()
        .with_assets(icons::Assets)
        .with_quit_mode(gpui::QuitMode::LastWindowClosed)
        .run(move |cx| {
            if !isolated
                && matches!(intent, routing::Intent::Edit | routing::Intent::Batch)
                && let Some(path) = paths.first()
            {
                picture::prepare_edit(path, cx);
            }
            cx.set_global(AppState::new(
                #[cfg(any(test, feature = "smoke"))]
                isolated,
            ));
            if !isolated && let Some(root) = app(cx).data_dir.clone() {
                install_crash_log(root);
            }
            #[cfg(feature = "smoke")]
            let scenario = launch.as_ref().map(|s| s.setup(cx));
            cx.on_window_closed(tabbar::window_closed).detach();
            state(cx).safe_mode = safe;
            AppState::observe_writers(cx);
            cx.on_app_quit(|cx| {
                AppState::shutdown(cx);
                std::future::ready(())
            })
            .detach();
            #[cfg(windows)]
            if !isolated {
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
            let editor = matches!(intent, routing::Intent::Edit | routing::Intent::Batch);
            let bounds = editor.then(|| default_window_bounds(cx));
            let open = open_window(bounds, None, minimized && cfg!(windows), cx);
            cx.spawn(async move |cx| match open.await {
                Ok(handle) => {
                    let _ = handle.update(cx, |_this, _w, cx| {
                        #[cfg(feature = "smoke")]
                        if let Some((mode, done)) = scenario {
                            _this.load_tabs(paths, None, _w, cx);
                            return mode.run(_w, cx, done);
                        }
                        routing::start(handle, paths, intent, minimized, incoming, cx);
                        asakoview_update::started();
                        if !safe {
                            updates::startup(cx);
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
    #[cfg(feature = "smoke")]
    if let Some(s) = session {
        s.verify()?;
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
