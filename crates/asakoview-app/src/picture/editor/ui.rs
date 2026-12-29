//! 工具常驻右侧；小窗口滚动工具区，导出和返回保持可见。
//! 单击会立即执行的几何按钮，与需在画面上继续拖动的工具分组显示。
use super::*;
use gpui::Stateful;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Back,
    Undo,
    Redo,
    Fit,
    Export,
    SaveAs,
    Queue(queue::Command),
    ChooseBatch,
    Cancel,
    Rotate(bool),
    Flip(bool),
    Border,
    Tool(Tool),
    Weight(usize),
    Color(usize),
    Text(bool),
    Format(Format),
    Quality(i8),
    Lossless,
}

impl Editor {
    /// 对照原图时只读；成片预览模式下支持直接导出或实时调节质量/无损并重算体积与画面。
    fn blocked(&self, action: Action) -> bool {
        if matches!(action, Action::Back | Action::Fit) {
            return false;
        }
        self.locked()
            || self.comparison.is_some()
                && (self.original()
                    || !matches!(
                        action,
                        Action::Export | Action::SaveAs | Action::Quality(_) | Action::Lossless
                    ))
    }
}
impl WorkspaceWindow {
    pub(crate) fn select_picture_color(
        &mut self,
        id: TabId,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_action(id, Action::Color(i), w, cx);
    }

    fn edit_action(&mut self, id: TabId, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        if app(cx).blocked() {
            return;
        }
        let colors = app(cx).config.brushes.picture_colors;
        let e = &mut pic_mut(cx, id).editor;
        if let Action::Cancel = action
            && let Some(task) = e.progress.as_mut()
        {
            task.cancel = true;
            cx.notify();
            return;
        }
        if e.busy() {
            return;
        }
        if let Action::Queue(cmd) = action {
            self.queue_action(id, cmd, w, cx);
            return;
        }
        if matches!(self.modal, Modal::BatchName(_)) || e.blocked(action) {
            return;
        }
        if self.modal == Modal::PictureText
            && !matches!(
                action,
                Action::Text(_) | Action::Color(_) | Action::Weight(_) | Action::Fit
            )
        {
            return;
        }
        let op = match action {
            Action::Rotate(true) => Some(Op::Clockwise),
            Action::Rotate(false) => Some(Op::CounterClockwise),
            Action::Flip(true) => Some(Op::FlipHorizontal),
            Action::Flip(false) => Some(Op::FlipVertical),
            Action::Border => Some(Op::Border(colors[e.color_slot], e.width())),
            _ => None,
        };
        if let Some(op) = op {
            self.preview_step(id, Step::Append(op), cx);
            return;
        }
        match action {
            Action::Back => self.leave_editor(id, w, cx),
            Action::Undo => self.preview_step(id, Step::Undo, cx),
            Action::Redo => self.preview_step(id, Step::Redo, cx),
            Action::Export => self.choose_output(id, w, cx),
            Action::SaveAs => self.choose_named_output(id, false, w, cx),
            Action::ChooseBatch => self.choose_batch(id, pic(cx, id).path.clone(), w, cx),
            Action::Fit => e.stage.reset(),
            Action::Tool(tool) => e.tool = tool,
            Action::Weight(i) => e.weight = i,
            Action::Color(i) => {
                e.color_slot = i;
                if let Some(draft) = &mut e.text {
                    draft.color = colors[i];
                }
            }
            Action::Text(true) => self.apply_text(id, cx),
            Action::Text(false) => self.cancel_text(id, cx),
            Action::Format(f) => e.format = f,
            Action::Quality(step) => {
                e.quality = e.quality.saturating_add_signed(step).clamp(5, 100)
            }
            Action::Lossless => e.lossless = !e.lossless,
            _ => {}
        }
        match action {
            Action::Format(_) => {
                pic_mut(cx, id).editor.notice.clear();
                batch::replan(id, cx);
            }
            // 质量与无损开关不影响目标路径与格式合法性，无需重扫全量文件；若处于成片预览则实时重算成片。
            Action::Quality(_) | Action::Lossless => {
                let e = &mut pic_mut(cx, id).editor;
                e.notice.clear();
                if e.comparison.as_ref().is_some_and(|c| c.bytes.is_some()) {
                    if let Some(old) = e.comparison.take() {
                        cx.drop_image(old.texture, Some(w));
                    }
                    self.compare_preview(id, true, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// 命令只复用原编辑器的事务入口；批量行先按路径找回下标，避免队列更新误删邻项。
    pub(crate) fn editor_command(
        &mut self,
        id: TabId,
        key: &str,
        path: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Action::*;
        use queue::Command;
        let e = &pic(cx, id).editor;
        if !e.active() || key == "run" && e.batch_export_label().is_none() {
            return;
        }
        let action = match key {
            "undo" => Undo,
            "redo" => Redo,
            "save_as" => SaveAs,
            "export" | "run" => Export,
            "crop" => Tool(super::Tool::Crop),
            "draw" => Tool(super::Tool::Pen),
            "fit_window" => Fit,
            "rotate_left" => Rotate(false),
            "rotate_right" => Rotate(true),
            "flip_x" => Flip(true),
            "flip_y" => Flip(false),
            "output" => Queue(Command::Page(true)),
            "remove" => {
                let index = if let Some(path) = path {
                    let Some(i) = e
                        .batch
                        .as_ref()
                        .and_then(|b| b.items.iter().position(|i| i.path == path))
                    else {
                        return;
                    };
                    Some(i)
                } else {
                    None
                };
                Queue(Command::Remove(index))
            }
            "clear" => {
                self.queue_action(id, Command::Select(Some(true)), w, cx);
                Queue(Command::Remove(None))
            }
            "add" => {
                let dialog = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some(tr("添加图片").into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = dialog.await {
                        let _ = this.update(cx, |v, cx| {
                            v.append_batch(
                                id,
                                paths
                                    .into_iter()
                                    .filter(|p| output::is_editable_picture(p))
                                    .collect(),
                                cx,
                            )
                        });
                    }
                })
                .detach();
                return;
            }
            _ => return,
        };
        self.edit_action(id, action, w, cx);
    }
    pub(crate) fn picture_editor(
        &mut self,
        id: TabId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        self.prepare_text(id, cx);
        let e = &pic(cx, id).editor;
        let typing = self.modal == Modal::PictureText;
        let width = self.chrome.pane_host.w / prefs(cx).ui_font_scale.max(1.);
        let compact = width < 980.;
        let stacked = width < 580. && !typing && e.progress.is_none();
        let controls = Controls {
            id,
            t,
            e,
            cx,
            typing: typing || matches!(self.modal, Modal::BatchName(_)),
        };
        let button = |label, action| controls.button(label, action);
        if let Some(b) = &e.batch {
            return controls.batch_editor(self, b, w);
        }
        let mut toolbar = row()
            .w_full()
            .flex_none()
            .h(px(46.))
            .px_3()
            .gap_1()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.line)
            .child(button(tr("返回看图"), Action::Back))
            .child(line(t))
            .when(!stacked && !typing && e.progress.is_none(), |d| {
                let room =
                    (width - if compact { 300. } else { 520. }) * prefs(cx).ui_font_scale.max(1.);
                d.child(self.workbench_tools(room, cx).w(px(room)).border_b_0())
            })
            .when(!typing, |b| b.child(div().flex_1()));
        // 输入框不能放在滚动工具栏底部：小窗点文字时可能根本看不到输入焦点。
        if typing {
            toolbar = toolbar
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .h(px(32.))
                        .px_2()
                        .rounded_md()
                        .bg(t.elevated)
                        .border_1()
                        .border_color(t.accent)
                        .child(self.editor(tr("输入文字后按 Enter"), cx)),
                )
                .child(button(tr("取消"), Action::Text(false)))
                .child(button(e.text_button(), Action::Text(true)));
        } else if let Some(task) = &e.progress {
            toolbar = toolbar.child(mono(cx).text_color(t.accent).child(trf!(
                "导出中  {} / {}",
                task.done,
                task.total
            )));
            if task.total > 1 {
                toolbar = toolbar.child(button(
                    if task.cancel {
                        tr("正在停止")
                    } else {
                        tr("停止批量")
                    },
                    Action::Cancel,
                ));
            }
        } else {
            if !compact {
                let status = if e.rendering {
                    tr("正在准备预览…").into()
                } else if e.dirty() {
                    trf!("{} 步编辑 · 尚未导出", e.history.undo.len())
                } else {
                    tr("原图不变").into()
                };
                toolbar = toolbar.child(
                    div()
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .mr_2()
                        .child(status),
                );
            }
            // 即使内置预览无法解码，仍可把原件交给外部工具。小窗只保留图标，
            // 不挤掉返回、撤销和导出。批量与文本输入时不提供单图交接。
            toolbar = toolbar
                .child(self.external_image_button(id, width < 760., cx))
                .child(
                    button(tr("批量编辑…"), Action::ChooseBatch).tooltip(|_, cx| {
                        cx.new(|_| Tip::text(tr("按相同比例对所选图片应用当前编辑").into()))
                            .into()
                    }),
                );
        }
        let base = col()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(toolbar)
            .when(stacked, |d| {
                d.child(self.workbench_tools(self.chrome.pane_host.w, cx))
            })
            .on_mouse_down(MouseButton::Right, cx.listener(Self::bar_menu));
        let Some(mut dims) = e.size() else {
            let message = if e.rendering {
                tr("正在准备编辑预览…").to_string()
            } else {
                e.notice.clone()
            };
            return base.child(
                row()
                    .flex_1()
                    .justify_center()
                    .p_5()
                    .text_color(t.muted)
                    .child(message),
            );
        };
        if e.tool == Tool::Crop {
            dims = e.stage.crop_size(dims);
        }
        let size_label = format!("{} × {}", dims.0, dims.1);
        let foot = row()
            .h(px(36.))
            .w_full()
            .px_3()
            .flex_none()
            .gap_2()
            .bg(t.chrome)
            .child(
                mono(cx)
                    .text_size(ui_size(12.))
                    .text_color(t.muted)
                    .child(size_label),
            )
            .child(div().flex_1())
            .when(!compact, |r| {
                r.child(
                    div()
                        .text_color(t.muted)
                        .text_size(ui_size(12.))
                        .child(tr("滚轮缩放 · 中键平移")),
                )
            })
            .child(button(tr("适应"), Action::Fit));
        let stage = col()
            .h_full()
            .min_w_0()
            .flex_1()
            .child(self.edit_stage(id, cx))
            .child(foot);
        let mut panel = controls.tools();
        panel = panel.child(controls.output());
        if !e.notice.is_empty() {
            panel = panel.child(
                div()
                    .text_size(ui_size(12.))
                    .text_color(t.accent)
                    .child(e.notice.clone()),
            );
        }
        let width = (257. * prefs(cx).ui_font_scale).clamp(240., 326.);
        let rail = div()
            .id(("picture-tools", id))
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(t.surface)
            .border_l_1()
            .border_color(t.line)
            .overflow_y_scroll()
            .child(panel);
        base.child(row().flex_1().min_h_0().w_full().child(stage).child(rail))
    }
}

pub(super) struct Controls<'a, 'cx> {
    pub(super) id: TabId,
    pub(super) t: Theme,
    pub(super) e: &'a Editor,
    pub(super) cx: &'a Context<'cx, WorkspaceWindow>,
    pub(super) typing: bool,
}
impl Controls<'_, '_> {
    pub(super) fn button(&self, label: &'static str, action: Action) -> Stateful<Div> {
        let Self {
            id,
            t,
            e,
            cx,
            typing,
        } = *self;
        let selected = match action {
            Action::Tool(tool) => e.tool == tool,
            Action::Weight(n) => e.weight == n,
            Action::Format(f) => e.format == f,
            Action::Lossless => e.lossless,
            Action::Queue(cmd) => cmd.selected(e),
            _ => false,
        };
        let enabled = if action == Action::Cancel {
            true
        } else if let Action::Queue(cmd) = action {
            cmd.enabled(e, typing)
        } else if e.busy()
            || e.blocked(action)
            || (typing
                && !matches!(
                    action,
                    Action::Color(_) | Action::Weight(_) | Action::Text(_) | Action::Fit
                ))
        {
            false
        } else {
            match action {
                Action::Back | Action::ChooseBatch => true,
                Action::Export if e.batch.is_some() => e
                    .batch
                    .as_ref()
                    .is_some_and(|b| b.plan.is_none() && b.ready > 0 && !b.finished),
                Action::Format(_) | Action::Lossless if e.batch.is_some() => true,
                Action::Undo => !e.history.undo.is_empty(),
                Action::Redo => !e.history.redo.is_empty(),
                Action::Text(true) => e.text.as_ref().is_some_and(|d| !d.value.trim().is_empty()),
                Action::Quality(step) => {
                    if step > 0 {
                        e.quality < 100
                    } else {
                        e.quality > 5
                    }
                }
                _ => e.preview.is_some(),
            }
        };
        let primary = matches!(
            action,
            Action::Export | Action::Text(true) | Action::Queue(queue::Command::Retry)
        );
        let bg = if primary {
            t.accent
        } else if selected {
            t.soft
        } else {
            t.chrome
        };
        let ink = if primary {
            t.elevated
        } else if selected {
            t.accent
        } else {
            t.ink
        };
        row()
            .id((label, id))
            .h(px(29.))
            .px_2()
            .rounded(px(7.))
            .justify_center()
            .text_size(ui_size(12.))
            .whitespace_nowrap()
            .bg(bg)
            .text_color(ink)
            .when(!enabled, |b| b.opacity(0.43))
            .when(enabled, |b| {
                b.cursor_pointer()
                    .hover(move |s| s.bg(mix(bg, ink, 0.09)))
                    .active(move |s| s.bg(mix(bg, ink, 0.18)))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.edit_action(id, action, w, cx)),
                    )
            })
            .when(action == Action::Tool(Tool::Eraser), |b| {
                b.gap_1().child(icon("eraser", 15.).text_color(ink))
            })
            .child(label)
    }
    pub(super) fn pair<const N: usize>(&self, items: [(&'static str, Action); N]) -> Div {
        row().gap(px(5.)).w_full().children(
            items
                .into_iter()
                .map(|(label, action)| self.button(label, action).flex_1()),
        )
    }
    pub(super) fn heading(&self, s: &'static str) -> Div {
        div()
            .mt_1()
            .text_size(ui_size(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.t.muted)
            .child(s)
    }
    pub(super) fn tools(&self) -> Div {
        let Self { id, t, e, cx, .. } = *self;
        let mut colors = row().w_full().justify_between().py(px(2.));
        let palette = app(cx).config.brushes.picture_colors;
        for (i, c) in palette.into_iter().enumerate() {
            let custom = i + 1 == palette.len();
            let enabled = !e.busy() && !e.blocked(Action::Color(i));
            colors = colors.child(
                row()
                    .id(("paint-color", i))
                    .size(px(25.))
                    .justify_center()
                    .rounded_full()
                    .border_2()
                    .border_color(
                        if e.color_slot == i && e.text.as_ref().is_none_or(|d| d.color == c) {
                            t.accent
                        } else {
                            t.surface
                        },
                    )
                    .child(overlays::brush::dot(c, custom, 17., t))
                    .when(!enabled, |b| b.opacity(0.43))
                    .when(enabled, |b| {
                        b.cursor_pointer()
                            .hover(move |s| s.bg(t.line))
                            .active(move |s| {
                                s.bg(mix(t.line, t.accent, 0.3)).border_color(t.accent)
                            })
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    Tip::text(if custom {
                                        format!("{} · #{c:06X}", tr("自定义色"))
                                    } else {
                                        format!("#{c:06X}")
                                    })
                                })
                                .into()
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                if custom {
                                    this.open_brush(overlays::brush::Target::Picture(id), w, cx)
                                } else {
                                    this.select_picture_color(id, i, w, cx)
                                }
                            }))
                    }),
            );
        }
        col()
            .w_full()
            .p_3()
            .gap(px(6.))
            .text_size(ui_size(12.))
            .child(self.heading(tr("变换")))
            .child(self.pair([
                (tr("左转 90°"), Action::Rotate(false)),
                (tr("右转 90°"), Action::Rotate(true)),
            ]))
            .child(self.pair([
                (tr("水平翻转"), Action::Flip(true)),
                (tr("垂直翻转"), Action::Flip(false)),
            ]))
            .child(self.heading(tr("画布工具")))
            .child(self.pair([
                (tr("裁剪"), Action::Tool(Tool::Crop)),
                (tr("画笔"), Action::Tool(Tool::Pen)),
                (tr("箭头"), Action::Tool(Tool::Arrow)),
            ]))
            .child(self.pair([
                (tr("直线"), Action::Tool(Tool::Line)),
                (tr("矩形"), Action::Tool(Tool::Rectangle)),
                (tr("椭圆"), Action::Tool(Tool::Ellipse)),
            ]))
            .child(self.pair([
                (tr("马赛克"), Action::Tool(Tool::Mosaic)),
                (tr("高斯模糊"), Action::Tool(Tool::Gaussian)),
                (tr("文字"), Action::Tool(Tool::Text)),
            ]))
            .child(
                self.button(tr("橡皮擦"), Action::Tool(Tool::Eraser))
                    .w_full(),
            )
            .child(div().text_color(t.accent).child(e.tool.hint()))
            .child(colors)
            .child(self.pair([
                (tr("小"), Action::Weight(0)),
                (tr("中"), Action::Weight(1)),
                (tr("大"), Action::Weight(2)),
            ]))
            .child(self.button(tr("添加内边框"), Action::Border).w_full())
    }
    pub(super) fn output(&self) -> Div {
        let Self { e, t, .. } = *self;
        let mut output = col()
            .w_full()
            .gap(px(6.))
            .mt_1()
            .border_t_1()
            .border_color(t.line)
            .pt_1()
            .child(self.heading(tr("导出格式")))
            .child(self.pair([
                ("PNG", Action::Format(Format::Png)),
                ("JPEG", Action::Format(Format::Jpeg)),
                ("WebP", Action::Format(Format::WebP)),
            ]))
            .child(self.pair([
                ("TIFF", Action::Format(Format::Tiff)),
                ("BMP", Action::Format(Format::Bmp)),
            ]));
        output = output.child(self.quality(false));
        let hint = if e.format == Format::Jpeg {
            tr("JPEG 透明处填白 · 仅导出静态画面")
        } else {
            tr("仅导出静态画面 · 不包含原始元数据")
        };
        output.child(div().text_color(t.muted).child(hint))
    }
    pub(super) fn quality(&self, overwrite: bool) -> Div {
        let e = self.e;
        let mut output = col().gap_1();
        let (jpeg, webp) = if overwrite {
            let b = e.batch.as_ref().unwrap();
            (b.has_jpeg, b.has_webp)
        } else {
            (e.format == Format::Jpeg, e.format == Format::WebP)
        };
        if webp {
            if overwrite {
                output = output.child(self.heading("WebP"));
            }
            output = output.child(self.button(
                if e.lossless {
                    tr("无损压缩  ✓")
                } else {
                    tr("无损压缩")
                },
                Action::Lossless,
            ));
        }
        if jpeg || webp && !e.lossless {
            let q = e.quality;
            if overwrite {
                output = output.child(self.heading(match (jpeg, webp && !e.lossless) {
                    (true, true) => "JPEG / WebP",
                    (true, false) => "JPEG",
                    _ => "WebP",
                }));
            }
            output = output.child(
                row()
                    .w_full()
                    .justify_between()
                    .child(self.button("−", Action::Quality(-5)))
                    .child(
                        mono(self.cx)
                            .text_size(ui_size(12.))
                            .child(trf!("质量  {q}", [q])),
                    )
                    .child(self.button("+", Action::Quality(5))),
            );
        }
        output
    }
}
