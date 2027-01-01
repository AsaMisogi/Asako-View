//! 只有显式构建 smoke 才编译参数表、样本和退出断言。
//! 临时目录由调用者持有到事件循环结束，所有拆窗和写入器都使用同一沙盒。
use crate::*;
use std::{cell::Cell, rc::Rc};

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Pdf,
    Parked,
    Text,
    Image,
    Strip,
    Deck,
    Extensions,
}

impl Mode {
    pub fn parse(arg: &std::ffi::OsStr) -> Option<Self> {
        Some(match arg.to_str()? {
            "--smoke" => Self::Pdf,
            "--smoke-parked" => Self::Parked,
            "--smoke-text" => Self::Text,
            "--smoke-image" => Self::Image,
            "--smoke-strip" => Self::Strip,
            "--smoke-presentation" => Self::Deck,
            "--smoke-extensions" => Self::Extensions,
            _ => return None,
        })
    }

    pub fn prepare(self, mut paths: Vec<PathBuf>) -> anyhow::Result<(Vec<PathBuf>, Session)> {
        let extensions_test = self == Self::Extensions;
        let deck_test = self == Self::Deck;
        let image_test = matches!(self, Self::Image | Self::Strip);
        let strip_test = self == Self::Strip;
        let text_test = self == Self::Text;
        if extensions_test {
            anyhow::ensure!(paths.is_empty(), "--smoke-extensions");
        } else if deck_test {
            anyhow::ensure!(
                paths.len() == 1
                    && DocumentKind::from_path(&paths[0]) == Some(DocumentKind::Presentation),
                "--smoke-presentation <至少两页且有备注的演示文稿>"
            );
        } else if image_test {
            anyhow::ensure!(
                !strip_test || paths.len() >= 8,
                "--smoke-strip 需至少 8 张图片"
            );
            anyhow::ensure!(
                paths.len() >= 2
                    && paths
                        .iter()
                        .all(|p| DocumentKind::from_path(p) == Some(DocumentKind::Image)),
                "--smoke-image 后至少传两张图片，第一张长边应超过 2300 像素"
            );
        } else {
            paths = smoke_samples(paths, text_test)?;
        }
        // 隔离在入口完成：所有冒烟会话（包括拆窗）从一开始就只知道临时路径。
        let sandbox = {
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
                std::fs::write(&md, include_str!("../../tests/reading.md"))?;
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
                    include_str!("../../tests/session.rhai"),
                )?;
            }
            dir
        };

        Ok((
            paths,
            Session {
                mode: self,
                sandbox,
                done: Rc::default(),
            },
        ))
    }

    pub fn run(self, w: &mut Window, cx: &mut Context<WorkspaceWindow>, done: Rc<Cell<bool>>) {
        match self {
            Self::Extensions => extensions::smoke::run(w, cx, done),
            Self::Deck => super::deck_run(w, cx, done),
            Self::Strip => super::strip::run(w, cx, done),
            Self::Image => super::image_run(w, cx, done),
            Self::Text => super::text_run(w, cx, done),
            Self::Pdf => super::run(w, cx, done),
            Self::Parked => super::parked_scenario::run(w, cx, done),
        }
    }
}

pub(crate) struct Session {
    mode: Mode,
    sandbox: tempfile::TempDir,
    done: Rc<Cell<bool>>,
}
impl Session {
    pub fn setup(&self, cx: &mut App) -> (Mode, Rc<Cell<bool>>) {
        i18n::apply(config::Language::ZhHans);
        let a = state(cx);
        if matches!(self.mode, Mode::Image | Mode::Strip) {
            // 样本复制会保留原始时间；按文件名前缀排序才能固定第一张大图。
            a.config.pictures.sort = config::PictureSort::Name;
        }
        if self.mode == Mode::Pdf {
            // 翻页场景固定验证零基 22..24、24..26 两组；不用默认的独立封面分组。
            a.config.double_cover_page = false;
        }
        a.extensions_test = self.mode == Mode::Extensions;
        a.smoke_writer(self.sandbox.path().join("settings.toml"));
        (self.mode, self.done.clone())
    }
    pub fn verify(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.done.get(), "未完成隐藏真书验证");
        if self.mode == Mode::Pdf {
            super::verify_exit(&self.sandbox.path().join("settings.toml"))?;
        }
        Ok(())
    }
}
