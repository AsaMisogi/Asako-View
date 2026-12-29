//! 外部编辑器只接收“程序路径 + 一个原图路径”。不拼接命令、不借助 Shell，
//! 不把尚未导出的内置编辑当成原图，更不把外部进程的退出当作保存成功。
use super::*;
use anyhow::{Result, ensure};
use asakoview_core::config::ExternalImageEditor;
use std::process::Command;

pub(super) fn edit_command(key: &str, config: &AppConfig) -> Cmd {
    if key == "ctrl+e"
        && config
            .external_image_editor
            .as_ref()
            .is_some_and(|e| e.ctrl_e)
    {
        Cmd::PictureExternal
    } else {
        Cmd::PictureEdit
    }
}

/// 菜单、右键和命令面板不能继续显示已经交给外部程序的快捷键。
pub(crate) fn edit_keys(cx: &App) -> (&'static str, &'static str) {
    if edit_command("ctrl+e", &app(cx).config) == Cmd::PictureExternal {
        ("Ctrl+S", "Ctrl+E")
    } else {
        ("Ctrl+E", "")
    }
}

fn check_program(exe: &Path) -> Result<()> {
    ensure!(
        exe.is_absolute()
            && exe
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && exe.is_file()
            && file_key(exe) != file_key(&std::env::current_exe()?),
        tr("请在系统设置中选择有效的外部编辑器（.exe）")
    );
    Ok(())
}

fn command(exe: &Path, path: &Path) -> Result<Command> {
    check_program(exe)?;
    ensure!(
        !path.as_os_str().is_empty() && path.is_file(),
        tr("图片不存在或无法读取")
    );
    let mut command = Command::new(exe);
    // 使用完整路径，不让以 '-' 开头的图片名被别的程序误认为命令选项。
    command.arg(std::path::absolute(path)?);
    Ok(command)
}

impl WorkspaceWindow {
    pub(super) fn external_image_button(
        &self,
        id: TabId,
        compact: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = theme(cx);
        let enabled = !pic(cx, id).editor.busy();
        let (label, tip) = if let Some(editor) = &app(cx).config.external_image_editor {
            let path = &editor.executable;
            (
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                trf!("用外部编辑器打开原图 · {}", path.display()),
            )
        } else {
            (
                tr("外部编辑器…").into(),
                tr("选择外部编辑器并打开原图").into(),
            )
        };
        row()
            .id(("external-image-editor", id))
            .h(px(29.))
            .px_2()
            .gap_1()
            .flex_none()
            .rounded(px(7.))
            .text_size(ui_size(12.))
            .bg(t.chrome)
            .text_color(t.ink)
            .child(icon("tear", 15.))
            .map(smoke_ui!(app(cx).isolated(), |b| {
                b.relative().child(self.probe_exact(smoke::EXTERNAL_EDITOR))
            }))
            .when(!compact, |b| {
                b.child(div().max_w(px(138.)).truncate().child(label))
            })
            .tooltip(move |_, cx| cx.new(|_| Tip::text(tip.clone())).into())
            .when(!enabled, |b| b.opacity(0.43))
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(move |s| s.bg(mix(t.chrome, t.ink, 0.09)))
                    .active(move |s| s.bg(mix(t.soft, t.accent, 0.08)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.open_external_image(id, pic(cx, id).path.clone(), w, cx)
                    }))
            })
    }

    /// 设置页只保存选择；在单图页首次点击时，选好程序就能继续打开当时那张图。
    pub(crate) fn pick_image_editor(
        &mut self,
        open_after: Option<TabId>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("选择图片编辑器（.exe）").into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let picked = picker.await.map_err(anyhow::Error::from).and_then(|r| r);
            let result = match picked {
                Ok(paths) => {
                    let Some(path) = paths.and_then(|v| v.into_iter().next()) else {
                        return;
                    };
                    cx.background_spawn(async move { check_program(&path).map(|_| path) })
                        .await
                }
                Err(e) => Err(e),
            };
            let _ = this.update_in(cx, |this, w, cx| {
                if app(cx).blocked() || this.closing.is_some() {
                    return;
                }
                let executable = match result {
                    Ok(exe) => exe,
                    Err(e) => return this.notify(e.to_string(), cx),
                };
                let config = &mut state(cx).config;
                let ctrl_e = config
                    .external_image_editor
                    .as_ref()
                    .is_some_and(|e| e.ctrl_e);
                config.external_image_editor = Some(ExternalImageEditor { executable, ctrl_e });
                app(cx).save();
                cx.refresh_windows();
                if let Some(id) = open_after
                    && this.nav.reading() == Some(id)
                    && let Some(p) = tab(cx, id).picture()
                    && p.editor.active()
                    && !p.editor.is_batch()
                {
                    this.open_external_image(id, p.path.clone(), w, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn open_external_image(
        &mut self,
        id: TabId,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if app(cx).blocked() || self.closing.is_some() || self.nav.reading() != Some(id) {
            return;
        }
        let e = &pic(cx, id).editor;
        if e.busy() || e.is_batch() || self.modal == Modal::PictureParam || e.typing() {
            return self.notify(tr("请先完成当前操作"), cx);
        }
        if path.as_os_str().is_empty() {
            return self.notify(tr("图片不存在或无法读取"), cx);
        }
        let Some(editor) = &app(cx).config.external_image_editor else {
            return self.pick_image_editor(Some(id), w, cx);
        };
        let exe = editor.executable.clone();
        let revision = e.revision();
        if !e.dirty() {
            return self.launch_image_editor(exe, path, cx);
        }
        let answer = w.prompt(
            gpui::PromptLevel::Warning,
            tr("只在外部编辑器中打开原图？"),
            Some(tr(
                "这里的编辑尚未导出，不会传给外部程序。若要保留修改，请先导出副本。",
            )),
            &[tr("继续编辑"), tr("打开原图")],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, _, cx| {
                    if this.nav.reading() == Some(id)
                        && let Some(p) = tab(cx, id).picture()
                        && p.editor.revision() == revision
                        && !p.editor.busy()
                        && p.path == path
                    {
                        this.launch_image_editor(exe, path, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn launch_image_editor(&mut self, exe: PathBuf, path: PathBuf, cx: &mut Context<Self>) {
        if app(cx).blocked() || self.closing.is_some() {
            return;
        }
        if app(cx).writing.contains(&file_key(&path)) {
            return self.notify(tr("请等待文件保存完成"), cx);
        }
        // 失效路径、慢磁盘和大型编辑器的启动都不占用 GPUI 主线程，也不驻留等待进程。
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    command(&exe, &path)?.spawn()?;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.notify(tr("已交给外部编辑器 · 返回看图后按 F5 刷新"), cx),
                Err(e) => this.notify(trf!("无法启动外部编辑器：{e}", [e]), cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_image_ctrl_e_is_delegated_after_opt_in() -> Result<()> {
        let mut config: AppConfig = toml::from_str("edit_image_in_new_window = true")?;
        assert_eq!(edit_command("ctrl+e", &config), Cmd::PictureEdit);
        config.external_image_editor = Some(ExternalImageEditor {
            executable: r"C:\图像 软件\编辑器.exe".into(),
            ctrl_e: false,
        });
        assert_eq!(edit_command("ctrl+e", &config), Cmd::PictureEdit);
        config.external_image_editor.as_mut().unwrap().ctrl_e = true;
        let mut restored: AppConfig = toml::from_str(&toml::to_string(&config)?)?;
        assert_eq!(restored.external_image_editor, config.external_image_editor);
        assert_eq!(edit_command("ctrl+e", &restored), Cmd::PictureExternal);
        for key in ["ctrl+s", "ctrl+shift+s"] {
            assert_eq!(edit_command(key, &restored), Cmd::PictureEdit);
        }
        restored.external_image_editor = None;
        assert_eq!(edit_command("ctrl+e", &restored), Cmd::PictureEdit);
        assert!(restored.edit_image_in_new_window);
        Ok(())
    }

    #[test]
    fn editor_gets_one_literal_filename() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("-昼 & 夜 100%.png");
        let exe = dir.path().join("图像 编辑器.EXE");
        std::fs::write(&path, b"sample")?;
        assert!(command(&exe, &path).is_err());
        std::fs::write(&exe, b"sample")?;
        assert!(command(&path, &path).is_err());
        assert!(command(&exe, Path::new("")).is_err());
        assert!(command(&exe, &dir.path().join("missing.png")).is_err());
        let cmd = command(&exe, &path)?;
        assert_eq!(cmd.get_program(), exe);
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [path.as_os_str()]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_process_opens_the_selected_file() -> Result<()> {
        // 由系统自带的只读命令替代第三方 GUI；检查 Windows 实际拆参后的文件内容，
        // 而不只是检查 Command 内部参数，也不要求开发机安装任何图片编辑器。
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("-昼 & 夜 100%.png");
        std::fs::write(&path, b"second\r\nfirst\r\n")?;
        let exe = PathBuf::from(std::env::var("SystemRoot")?).join(r"System32\sort.exe");
        let output = command(&exe, &path)?.output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"first\r\nsecond\r\n");
        Ok(())
    }
}
