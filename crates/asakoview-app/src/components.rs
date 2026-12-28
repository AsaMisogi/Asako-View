//! 只有用户点击安装才联网。全局只运行一个安装任务；书籍重试队列属于原窗口，
//! 安装过程中关掉设置或关闭一个窗口，不会把书挪到另一扇窗口。
use super::*;
use anyhow::{Context as _, Result, ensure};

#[derive(Default)]
pub enum State {
    #[default]
    Unknown,
    Missing,
    Available,
    Installing,
    Failed(String),
}

pub fn detect(cx: &mut App) {
    if matches!(app(cx).components, State::Installing) {
        return;
    }
    let task = cx.background_spawn(async { ebook::converter() });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let slot = &mut state(cx).components;
            if !matches!(slot, State::Installing) {
                match result {
                    Ok(_) => *slot = State::Available,
                    Err(e) if !e.is::<ebook::MissingConverter>() => {
                        *slot = State::Failed(e.to_string())
                    }
                    Err(_) if !matches!(slot, State::Failed(_)) => *slot = State::Missing,
                    _ => {}
                }
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

#[cfg(windows)]
fn install() -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::{env, fs, process::Command};
    match ebook::converter() {
        Ok(_) => return Ok(()),
        Err(e) if !e.is::<ebook::MissingConverter>() => return Err(e),
        _ => {}
    }
    let local = PathBuf::from(env::var_os("LOCALAPPDATA").context(tr("无法访问本地应用目录"))?);
    let target = local.join("AsakoView/Calibre Portable");
    ensure!(
        !target.try_exists()?,
        tr("已有不完整的组件目录，请检查后重试")
    );
    // 安装器把自己追加的 “Calibre Portable” 也算进 58 字符上限。
    // 默认配置下用户主目录比 LocalAppData 短 14 个字符。保持同卷，完成后可原子改名。
    let base = env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|home| {
            home.is_absolute()
                && home.components().next() == local.components().next()
                && home.as_os_str().len() < local.as_os_str().len()
        })
        .unwrap_or_else(|| local.clone());
    let stage = tempfile::Builder::new().prefix("av").tempdir_in(base)?;
    ensure!(
        stage.path().join("Calibre Portable").as_os_str().len() <= 58,
        tr("路径过长，请从官网下载并安装 Calibre")
    );
    let powershell = PathBuf::from(env::var_os("SystemRoot").context("Windows")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    // 只执行编译进应用的固定脚本，无用户输入拼接。路径经环境传递，避免空格和引号变成命令。
    let script = include_str!("../../../scripts/fetch-calibre.ps1");
    let result = Command::new(&powershell)
        .creation_flags(0x08000000)
        .current_dir(stage.path())
        // 不继承启动器（例如 PowerShell 7）的插件路径；使用系统自带的校验模块。
        .env("PSModulePath", powershell.parent().unwrap().join("Modules"))
        .env("ASAKOVIEW_STAGE", stage.path())
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); & {{\n{script}\n}} -ForApp"
        ))
        .output()?;
    if !result.status.success() {
        let detail = String::from_utf8_lossy(&result.stderr);
        let reason = detail
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or("")
            .chars()
            .take(140)
            .collect::<String>();
        anyhow::bail!(
            "{} · {reason}",
            tr("下载、校验或安装失败，请重试或从官网下载")
        );
    }
    let folder = stage.path().join("Calibre Portable");
    ensure!(
        folder.join("Calibre/ebook-convert.exe").is_file(),
        tr("未找到已安装的排版器")
    );
    fs::create_dir_all(target.parent().unwrap())?;
    fs::rename(folder, target)?;
    ebook::converter()?;
    Ok(())
}

pub fn start(cx: &mut App) {
    if app(cx).isolated() || matches!(app(cx).components, State::Installing) {
        return;
    }
    state(cx).components = State::Installing;
    cx.refresh_windows();
    let task = cx.background_spawn(async {
        #[cfg(windows)]
        return install();
        #[cfg(not(windows))]
        anyhow::bail!(tr("请安装 Calibre"))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        let windows = cx.update(|cx| {
            let ok = result.is_ok();
            state(cx).components = match result {
                Ok(()) => State::Available,
                Err(e) => State::Failed(e.to_string()),
            };
            cx.refresh_windows();
            if ok { cx.windows() } else { vec![] }
        });
        for h in windows
            .into_iter()
            .filter_map(|h| h.downcast::<WorkspaceWindow>())
        {
            let _ = h.update(cx, |v, w, cx| {
                if !v.retry_books.is_empty() && !v.parked && v.closing.is_none() {
                    v.retry_books(config::EbookEngine::Calibre, w, cx);
                }
            });
        }
    })
    .detach();
}

impl WorkspaceWindow {
    /// 排版器是全局组件；等待中的书始终留在各自阅读器，设置只代为触发重试。
    pub fn pending_reader(&self, cx: &App) -> Option<gpui::WindowHandle<Self>> {
        if !self.settings_only {
            return None;
        }
        let r = &app(cx).routing;
        cx.windows()
            .into_iter()
            .filter_map(|h| h.downcast::<Self>())
            .find(|h| {
                h.read(cx).is_ok_and(|v| {
                    !v.parked
                        && !v.retry_books.is_empty()
                        && v.closing.is_none()
                        && r.scope(v.entity_id) == r.scope(self.entity_id)
                })
            })
    }
    pub fn retry_books(
        &mut self,
        engine: config::EbookEngine,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_only {
            if let Some(h) = self.pending_reader(cx) {
                let _ = h.update(cx, |v, w, cx| {
                    v.retry_books(engine, w, cx);
                    w.activate_window();
                });
            }
            cx.notify();
            return;
        }
        let mut books = vec![];
        for (path, tab_id) in std::mem::take(&mut self.retry_books) {
            if engine == config::EbookEngine::Native && !ebook::native::supports(&path) {
                self.retry_books.push((path, tab_id));
            } else if let Some(id) = tab_id {
                // 等待安装时原签仍可阅读。已关闭的标签不复活，继续原生阅读不重新解析。
                if self.nav.tabs.contains(&id) && tab(cx, id).path().as_ref() == Some(&path) {
                    if engine == config::EbookEngine::Native {
                        self.activate(id, w, cx);
                    } else {
                        self.load_at(
                            vec![path],
                            None,
                            tree::OpenAt::Book(Some(id), engine),
                            w,
                            cx,
                        );
                    }
                }
            } else {
                books.push(path);
            }
        }
        if !books.is_empty() {
            self.load_at(books, None, tree::OpenAt::Book(None, engine), w, cx);
        }
    }
}
